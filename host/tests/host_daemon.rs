//! `myhost host` against temp profiles and a temp `XDG_RUNTIME_DIR` only. The hosting
//! backend is a script that runs the real `myhost` for `init`, `configure` and
//! `local-launch` and this test binary's `stub_serve` for `serve` (no QUIC, no mDNS).
use mygs_host::feature::TrustedClient;
use mygs_host::host_daemon::{self, Options, prefs::Preferences, supervise::Timing, wire};
use mygs_host::launch_resolver::{self, RuntimeContext};
use mygs_library::sha256_hex;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[path = "host_daemon/agreed.rs"]
mod agreed;
#[path = "host_daemon/asks.rs"]
mod asks;
#[path = "host_daemon/epic_uninstall.rs"]
mod epic_uninstall;
#[path = "host_daemon/extension_asks.rs"]
mod extension_asks;
#[path = "host_daemon/extension_store.rs"]
mod extension_store;
#[path = "host_daemon/game_builds.rs"]
mod game_builds;
#[path = "host_daemon/game_inputs.rs"]
mod game_inputs;
#[path = "host_daemon/game_updates.rs"]
mod game_updates;
#[path = "host_daemon/recomp_changes.rs"]
mod recomp_changes;
#[path = "host_daemon/steam_uninstall.rs"]
mod steam_uninstall;
mod support;
#[path = "host_daemon/test_releases.rs"]
mod test_releases;
use support::library_fixture::*;

const STUB_ENV: &str = "MYGS_HOST_DAEMON_STUB_NATIVE";
const PHONE: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

struct Host {
    f: Fixture,
    profile: PathBuf,
    runtime: PathBuf,
    task: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
}

impl Host {
    fn control(&self) -> PathBuf {
        self.runtime
            .join(mygs_host::host_daemon::wire::directory_name().unwrap())
            .join("control.sock")
    }
    fn api(&self) -> PathBuf {
        self.runtime
            .join(mygs_host::host_daemon::wire::directory_name().unwrap())
            .join("api.sock")
    }
    fn native(&self) -> PathBuf {
        self.profile.join("native")
    }
    async fn op(&self, request: Value) -> Value {
        let (header, body) = wire::call(&self.control(), &request).await.unwrap();
        assert_eq!(header["status"], 200, "{request}");
        serde_json::from_slice(&body).unwrap()
    }
    /// `op` for an install as the app sends it: with the `agreed` of an inspect just before.
    async fn agreed_op(&self, mut request: Value) -> Value {
        request["agreed"] = self.agree(&request).await;
        self.op(request).await
    }
    /// What an inspect of the release that `request` installs shows; null when it is refused.
    async fn agree(&self, request: &Value) -> Value {
        let mut inspect = json!({"type": "extensions.inspect", "test_releases": true});
        let named = request["type"] == "extensions.install_release";
        for key in ["id", "url", "tag"] {
            if let Some(value) = request.get(key).filter(|_| named || key == "url") {
                inspect[key] = value.clone();
            }
        }
        self.op(inspect).await["summary"]["agreed"].clone()
    }
    async fn api_call(&self, request: Value) -> (u64, Value, Vec<u8>) {
        let (header, body) = wire::call(&self.api(), &request).await.unwrap();
        (header["status"].as_u64().unwrap(), header, body)
    }
    async fn wait_state(&self, state: &str, limit: Duration) -> Value {
        let deadline = Instant::now() + limit;
        loop {
            let status = self.op(json!({"type": "status"})).await;
            if status["state"] == state {
                return status;
            }
            assert!(Instant::now() < deadline, "never reached {state}: {status}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    fn events(&self) -> Vec<String> {
        fs::read_to_string(self.profile.join("stub-events"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
    /// Waits until the stub worker was started `count` times.
    async fn wait_starts(&self, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.starts() < count {
            assert!(Instant::now() < deadline, "{:?}", self.events());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    fn starts(&self) -> usize {
        self.events().iter().filter(|e| *e == "start").count()
    }
    async fn shutdown(&mut self) -> anyhow::Result<()> {
        assert_eq!(
            self.op(json!({"type": "shutdown"})).await,
            json!({"ok": true})
        );
        tokio::time::timeout(Duration::from_secs(30), self.task.take().unwrap())
            .await
            .unwrap()
            .unwrap()
    }
}

/// Backend script: `serve` runs `stub_serve` in this test binary, the rest the real myhost.
/// Every local game plays in Streamscope, so only a test that set a fixture
/// compositor and the `local-display` marker gets it; the others force the game's own window
/// with the test-only `MYGS_LOCAL_PLAY` and never start a real compositor.
fn backend(dir: &Path) -> PathBuf {
    let path = dir.join("backend");
    // The pinned in-process host gives its children the pin (`home::pinned_env`); the
    // script drops the redirecting variables a developer's shell might still carry.
    let script = format!(
        "#!/bin/sh\nunset {redirects}\nif [ \"$1\" = local-launch ] && [ -f '{}'/deny-fixture-launch ]; then\n  : > '{}'/fixture-launch-attempted\n  exit 1\nfi\nif [ \"$1\" = serve ]; then\n  {STUB_ENV}=\"$2\" exec '{}' --exact stub_serve --nocapture --test-threads=1\nfi\nplay=own-window\n[ ! -f '{}'/local-display ] || play=wayland\nMYGS_LOCAL_PLAY=$play exec '{}' \"$@\"\n",
        dir.display(),
        dir.display(),
        std::env::current_exe().unwrap().display(),
        dir.display(),
        mygs_host_binary().display(),
        redirects = REDIRECTS.join(" "),
    );
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn timing() -> Timing {
    Timing {
        poll: Duration::from_millis(50),
        start_timeout: Duration::from_secs(10),
        retry_first: Duration::from_millis(200),
        retry_max: Duration::from_millis(800),
        management_timeout: Duration::from_secs(10),
        shutdown_wait: Duration::from_millis(600),
        term_grace: Duration::from_millis(600),
        shutdown_cap: Duration::from_secs(20),
        local_deadline: Duration::from_secs(15),
        local_stop_deadline: Duration::from_secs(15),
        reload_debounce: Duration::from_millis(50),
        uninstall_upload: Duration::from_secs(60),
    }
}

/// A UDP port no other test in this binary was given (the kernel picks it; the socket is
/// closed again so the host can bind it).
fn free_udp_port() -> u16 {
    static GIVEN: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    loop {
        let port = std::net::UdpSocket::bind("0.0.0.0:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut given = GIVEN.lock().unwrap();
        if !given.contains(&port) {
            given.push(port);
            return port;
        }
    }
}

fn start(autostart: bool, prefs: Option<String>) -> Host {
    start_with(autostart, prefs, None)
}

fn start_with(autostart: bool, prefs: Option<String>, stub_mode: Option<&str>) -> Host {
    start_on(fixture(), autostart, prefs, stub_mode)
}

fn start_on(f: Fixture, autostart: bool, prefs: Option<String>, stub_mode: Option<&str>) -> Host {
    start_timed(f, autostart, prefs, stub_mode, timing())
}

fn start_timed(
    f: Fixture,
    autostart: bool,
    prefs: Option<String>,
    stub_mode: Option<&str>,
    timing: Timing,
) -> Host {
    start_full(f, autostart, prefs, stub_mode, timing, offline_installer())
}

fn start_full(
    f: Fixture,
    autostart: bool,
    prefs: Option<String>,
    stub_mode: Option<&str>,
    timing: Timing,
    installer: host_daemon::extensions::InstallerConfig,
) -> Host {
    let secrets =
        std::sync::Arc::new(mygs_host::host_daemon::extension_secrets::MemorySecrets::default());
    start_with_secrets(f, autostart, prefs, stub_mode, timing, installer, secrets)
}

fn start_with_secrets(
    f: Fixture,
    autostart: bool,
    prefs: Option<String>,
    stub_mode: Option<&str>,
    timing: Timing,
    installer: host_daemon::extensions::InstallerConfig,
    extension_secrets: std::sync::Arc<dyn mygs_host::host_daemon::extension_secrets::SecretStore>,
) -> Host {
    hermetic_home();
    let profile = f.base.join("profile");
    fs::create_dir_all(&profile).unwrap();
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o700)).unwrap();
    if let Some(mode) = stub_mode {
        fs::write(profile.join("stub-mode"), mode).unwrap();
    }
    if let Some(prefs) = prefs {
        fs::write(profile.join("streaming.ini"), prefs).unwrap();
    }
    let runtime = f.base.join("run");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let options = Options {
        profile: profile.clone(),
        runtime: runtime.clone(),
        backend: backend(&f.base),
        autostart,
        library: f.inputs.clone(),
        extension_timeouts: timeouts(),
        extension_secrets,
        installer,
        source_keys: vec![],
        built_in_source: None,
        image_fetch: std::sync::Arc::new(
            mygs_host::host_daemon::extension_sources::CurlImages::default(),
        ),
        timing,
        legacy_process_prefix: Some("mygs-no-such-process".into()),
        steam_helper: Some(f.base.join("steam-helper.py")),
        network: false,
    };
    let task = tokio::spawn(host_daemon::run(options));
    Host {
        f,
        profile,
        runtime,
        task: Some(task),
    }
}

async fn started(autostart: bool, prefs: Option<String>) -> Host {
    sockets_up(start(autostart, prefs)).await
}

/// Deletes a folder in which the running host or its adapter can still make a file.
fn empty_away(folder: &Path) {
    for _ in 0..100 {
        match fs::remove_dir_all(folder) {
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                std::thread::sleep(Duration::from_millis(10))
            }
            result => return result.unwrap(),
        }
    }
    panic!("{} never got empty", folder.display());
}

async fn sockets_up(host: Host) -> Host {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !(host.control().exists() && host.api().exists()) {
        if host.task.as_ref().is_some_and(|t| t.is_finished()) {
            let mut host = host;
            panic!("the host stopped: {:?}", host.task.take().unwrap().await);
        }
        assert!(Instant::now() < deadline, "sockets never appeared");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    host
}

fn prefs_with_port(port: u16) -> String {
    format!("[host]\nport={port}\nname=Test Host\n\n[quality]\nfps=60\n")
}

/// Stand-in for `myhost serve`: answers the management socket like the worker and records
/// what it was asked in `<profile>/stub-events` (outside `native/`, which `init` wants empty).
/// `<profile>/stub-mode`: `fail` exits at once, `stubborn` acknowledges `shutdown` but stays
/// and ignores SIGTERM, `hold` waits before it opens its socket, `busy` never answers
/// a `reload` and reports what it changed once the mode is gone. `<profile>/stub-running` holds
/// the running game id. The stub writes its pid to `<profile>/stub-pid`.
#[test]
fn stub_serve() {
    let Some(native) = std::env::var_os(STUB_ENV).map(PathBuf::from) else {
        return;
    };
    let profile = native.parent().unwrap().to_path_buf();
    let mode = {
        let profile = profile.clone();
        move || {
            fs::read_to_string(profile.join("stub-mode"))
                .unwrap_or_default()
                .trim()
                .to_owned()
        }
    };
    let event = {
        let profile = profile.clone();
        move |e: &str| {
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(profile.join("stub-events"))
                .unwrap();
            writeln!(f, "{e}").unwrap();
        }
    };
    fs::write(profile.join("stub-pid"), std::process::id().to_string()).unwrap();
    event("start");
    if mode() == "fail" {
        std::process::exit(1);
    }
    while mode() == "hold" {
        std::thread::sleep(Duration::from_millis(20));
    }
    let config: Value =
        serde_json::from_slice(&fs::read(native.join("host.json")).unwrap()).unwrap();
    let socket = PathBuf::from(config["integration"]["management_socket"].as_str().unwrap());
    let bind = config["bind"].as_str().unwrap().to_owned();
    let playing_event = {
        let profile = profile.clone();
        move |e: &str| {
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(profile.join("stub-playing"))
                .unwrap();
            writeln!(f, "{e}").unwrap();
        }
    };
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(async move {
        let listener = mygs_host::management::Listener::bind(&socket).await.unwrap();
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        let status = |restart: bool| {
            let running = fs::read_to_string(profile.join("stub-running")).ok().map(|s| s.trim().to_owned());
            let roster: Value = fs::read(profile.join("stub-roster")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
            json!({"controller_roster": roster,"ok": true, "state": "ready", "error": null, "generation": 1, "address": bind, "running": running,
                "session_id": null, "owner_uuid": null, "paired_devices": [{"id": PHONE, "name": "Phone", "paired_at": 1_700_000_000_000_u64}],
                "connections": [], "active": {}, "configured": {"compositor_binary": "/stub/gamescope"},
                "session_configuration": null, "restart_required": restart, "applies": "next-launch",
                "video": null, "audio_codec": null, "input_capabilities": {"controller_slots": 4}, "media_state": null, "runtime": null})
        };
        // Reloads taken while `busy`: their open connections and the last bind they asked for.
        let (mut unanswered, mut late_bind) = (Vec::new(), None::<String>);
        loop {
            tokio::select! {
                _ = term.recv() => {
                    event("sigterm");
                    if mode() != "stubborn" { std::process::exit(0) }
                }
                stream = listener.accept() => {
                    let Ok(mut stream) = stream else { continue };
                    let Ok(request) = mygs_host::management::read_request(&mut stream).await else { continue };
                    use mygs_host::management::Request;
                    let (reply, exit) = match request {
                        Request::Status {} => {
                            let late = late_bind.as_ref().is_some_and(|b| *b != bind);
                            (status(late && mode() != "busy"), false)
                        }
                        Request::SelfStream {} => (json!({"ok": false, "error": "no running game"}), false),
                        Request::LocalReturn {} => (json!({"ok": true, "window": true}), false),
                        Request::Close { .. } => { event("close"); (status(false), false) }
                        Request::Reload { config } => {
                            let new_bind = config.map(|c| c.bind.to_string()).unwrap_or_default();
                            event(&format!("reload {new_bind}"));
                            if mode() == "busy" {
                                late_bind = Some(new_bind);
                                unanswered.push(stream);
                                continue;
                            }
                            (status(new_bind != bind), false)
                        }
                        Request::MetricsHttp { .. } => (json!({"ok": true}), false),
                        Request::ControllerSwap { .. } => (json!({"ok": true}), false),
                        Request::Group { .. } => (json!({"ok": true}), false),
                        Request::ControllerVirtualPad { .. } => (json!({"ok": true}), false),
                        // `controller-layouts <game> <active profiles>`; applied only to the running game.
                        Request::ControllerLayouts { game, layouts } => {
                            event(&format!("controller-layouts {game} {}", serde_json::to_string(&layouts).unwrap()));
                            let running = fs::read_to_string(profile.join("stub-running")).ok();
                            if running.as_deref().map(str::trim) == Some(game.as_str()) {
                                (json!({"ok": true}), false)
                            } else {
                                (json!({"ok": false, "error": "not_running"}), false)
                            }
                        }
                        Request::ControllerLeaveHost { .. } => (json!({"ok": true}), false),
                        Request::ControllerJoinHost { .. } => (json!({"ok": true}), false),
                        // Recorded apart from `stub-events`, whose order other tests check:
                        // `stub-playing` gets `playing <bool>`.
                        Request::Playing { active, .. } => { playing_event(&format!("playing {active}")); (json!({"ok": true}), false) }
                        Request::Shutdown {} => { event("shutdown"); (json!({"ok": true, "state": "stopped"}), mode() != "stubborn") }
                    };
                    let _ = mygs_host::management::write_reply(&mut stream, &reply).await;
                    if exit {
                        event("exit");
                        std::process::exit(0);
                    }
                }
            }
        }
    });
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A store family failure no store code describes (`errors::store_failure`).
fn store_failed(message: &str) -> Value {
    json!({"ok": false, "message": message, "error": {"category": "internal", "code": "store-failed", "message": message}})
}

const STATUS_KEYS: [&str; 39] = [
    "machine_name",
    "address",
    "host_name",
    "backend",
    "clients",
    "error",
    "hid",
    "hosting_enabled",
    "local_game_error",
    "local_game_error_category",
    "local_game_error_code",
    "local_game_id",
    "local_game_running",
    "local_game_title",
    "management_operations_active",
    "native",
    "now_playing",
    "ownership_blocked",
    "port",
    "preparation_blocked",
    "session",
    "state",
    "steam_service_notice",
    "stream_game_running",
    "playing_device",
    "playing_device_id",
    "game_id",
    "game_title",
    "running_game_id",
    "stop_after_game",
    "local_game_generation",
    "local_game_preparing",
    "local_game_spawned",
    "local_game_stage",
    "local_game_stages",
    "local_game_note",
    "local_game_choice",
    "local_game_offline",
    "local_game_update",
];

#[tokio::test(flavor = "multi_thread")]
async fn singleton_sockets_and_control_ops_without_hosting() {
    let mut host = started(false, None).await;
    // Folder 0700, sockets 0600.
    let dir = host
        .runtime
        .join(mygs_host::host_daemon::wire::directory_name().unwrap());
    assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    for s in [host.control(), host.api()] {
        assert_eq!(s.metadata().unwrap().mode() & 0o777, 0o600);
    }
    // A second host on the same runtime folder refuses to start.
    let second = Options {
        profile: host.profile.clone(),
        runtime: host.runtime.clone(),
        backend: backend(&host.f.base),
        autostart: false,
        library: host.f.inputs.clone(),
        extension_timeouts: timeouts(),
        extension_secrets: std::sync::Arc::new(
            mygs_host::host_daemon::extension_secrets::MemorySecrets::default(),
        ),
        installer: offline_installer(),
        source_keys: vec![],
        built_in_source: None,
        image_fetch: std::sync::Arc::new(
            mygs_host::host_daemon::extension_sources::CurlImages::default(),
        ),
        timing: timing(),
        legacy_process_prefix: None,
        steam_helper: None,
        network: false,
    };
    assert_eq!(
        host_daemon::run(second).await.unwrap_err().to_string(),
        "MyGS host is already running"
    );

    let status = host.op(json!({"type": "status"})).await;
    let mut keys: Vec<&str> = status
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    let mut expected: Vec<&str> = STATUS_KEYS.to_vec();
    expected.sort();
    assert_eq!(keys, expected);
    assert_eq!(status["management_operations_active"], false);
    assert_eq!(status["preparation_blocked"], false);
    assert_eq!(
        (
            &status["state"],
            &status["error"],
            &status["backend"],
            &status["native"],
            &status["port"],
            &status["session"]
        ),
        (
            &json!("Stopped"),
            &json!(""),
            &json!("Native MyGS"),
            &json!({}),
            &json!(0),
            &json!("")
        )
    );
    assert_eq!(
        (&status["clients"], &status["hid"]),
        (&json!([]), &json!({}))
    );
    assert_eq!(
        (
            &status["local_game_running"],
            &status["stream_game_running"]
        ),
        (&json!(false), &json!(false))
    );
    assert_eq!(host.op(json!({"type": "native-status"})).await, json!({}));
    // Early launch checks are local and cached per page.
    assert_eq!(
        host.op(json!({"type": "launch.check", "gameId": "../x"}))
            .await["ok"],
        false
    );
    let check = host
        .op(json!({"type": "launch.check", "gameId": "0f".repeat(32)}))
        .await;
    assert_eq!(
        (&check["ok"], &check["ready"], &check["blockers"]),
        (&json!(true), &json!(false), &json!(["not_installed"]))
    );
    assert_eq!(
        host.op(json!({"type": "launch.check.discard", "gameId": "0f".repeat(32)}))
            .await,
        json!({"ok": true})
    );
    assert_eq!(
        host.op(json!({"type": "get-preferences"})).await,
        Preferences::default().to_json()
    );
    assert_eq!(
        host.op(json!({"type": "reload-library"})).await,
        json!({"ok": true})
    );

    let fail = |e: &str| json!({"ok": false, "error": e});
    assert_eq!(
        host.op(json!({"type": "nope"})).await,
        fail("unknown-request")
    );
    assert_eq!(host.op(json!({})).await, fail("unknown-request"));
    // The notification store is wired into the daemon (empty on a fresh data folder).
    assert_eq!(
        host.op(json!({"type": "notifications.list"})).await,
        json!({"notifications": []})
    );
    assert_eq!(
        host.op(json!({"type": "notifications.pending"})).await,
        json!({"notifications": []})
    );
    // The app's cursor on library changes: a fresh cursor is told where things stand.
    let changes = host.op(json!({"type": "library.changes"})).await;
    assert_eq!(
        (&changes["ok"], &changes["art"], &changes["complete"]),
        (&json!(true), &json!([]), &json!(true))
    );
    assert!(changes["library"].is_u64() && changes["seq"].is_u64());
    for op in [
        "get-emulator-preferences",
        "set-emulator-preferences",
        "get-additional-content",
        "check-emulator-update",
    ] {
        // Emulator settings live on the extension pages.
        assert_eq!(
            host.op(json!({"type": op})).await,
            fail("unknown-request"),
            "{op}"
        );
    }
    assert_eq!(
        host.op(json!({"type": "stop-game"})).await,
        fail("Hosting is not ready or game Close is pending.")
    );
    // start-local-game: exact keys, types and target.
    let doom = rom_hash(b"local:doom");
    let invalid = fail("Invalid local launch request.");
    for request in [
        json!({"type": "start-local-game"}),
        json!({"type": "start-local-game", "game": 7}),
        json!({"type": "start-local-game", "game": doom, "extra": 1}),
        json!({"type": "start-local-game", "game": doom, "stream_target": {"width": 1921, "height": 1080, "fps": 60}}),
        json!({"type": "start-local-game", "game": doom, "stream_target": {"width": 1920, "height": 1080, "fps": 20}}),
    ] {
        assert_eq!(host.op(request.clone()).await, invalid, "{request}");
    }
    let no_recipe = fail("No local launch recipe is available.");
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": "c".repeat(64)}))
            .await,
        no_recipe
    );
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": sha256_hex("steam:268910")}))
            .await,
        no_recipe,
        "Steam without recipe"
    );

    // Not JSON: 400 invalid-json with the daemon header.
    let (header, body) = {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::UnixStream::connect(host.control())
            .await
            .unwrap();
        s.write_all(b"not json\n").await.unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).await.unwrap();
        let end = all.iter().position(|b| *b == b'\n').unwrap();
        (
            serde_json::from_slice::<Value>(&all[..end]).unwrap(),
            all[end + 1..].to_vec(),
        )
    };
    assert_eq!(
        header,
        json!({"status": 400, "content_type": "application/json", "length": body.len(), "etag": ""})
    );
    assert_eq!(body, br#"{"error":"invalid-json"}"#);
    // An oversized request is dropped without a reply.
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::UnixStream::connect(host.control())
            .await
            .unwrap();
        let _ = s.write_all(&vec![b' '; 70 * 1024]).await;
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all).await;
        assert!(all.is_empty());
    }

    host.shutdown().await.unwrap();
    assert!(
        !host.control().exists() && !host.api().exists(),
        "sockets removed at exit"
    );
    // The lock is free again.
    let again = started(false, None).await;
    drop(again);
}

#[tokio::test(flavor = "multi_thread")]
async fn preferences_round_trip_keeps_unknown_lines() {
    let fixture = "; written by hand\n[General]\nkeep=me\n\n[audio]\ncodec=opus\nlocal_monitor=false\nlocal_sink=\n\n[controller_audio]\nenabled=true\nport=0\n\n[display]\nshow_local=false\n\n[host]\nbackend=/opt/kytyps5/libexec/myhost\ndisconnect_grace=20\nname=GamingPc\nport=49188\n\n[quality]\nadapter=\nbitrate=20\ncodec=HEVC\nencoder=auto\nfec=false\nfps=60\nresolution=Native\n\n[zzz]\nunknown=\"a, b\"\n";
    let mut host = started(false, Some(fixture.into())).await;
    let path = host.profile.join("streaming.ini");
    let got = host.op(json!({"type": "get-preferences"})).await;
    // Two literals: one would pass `json!`'s recursion limit.
    let mut expected = json!({"port": 49188, "resolution": "Native", "fps": 60, "bitrate": 20, "codec": "HEVC", "adapter": "",
        "encoder": "auto", "audio_codec": "opus", "local_audio_sink": "", "fec_enabled": false, "local_audio": false,
        "show_local": false, "disconnect_grace": 20, "host_name": "GamingPc",
        "quiet_while_streaming": true, "qos": "off", "keyframe_pacing": "auto", "media_port": 49189,
        "stream_priority": "auto", "vbv_allowance": 0, "min_frame_rate": false, "nvenc_spatial_aq": false,
        "nvenc_multipass": false, "encoder_probe": "auto", "nvenc_backend": "gstreamer",
        "nvenc_split_frame": "auto", "keep_awake": true, "log_level": "normal"});
    let stage_b = json!({"bind": "", "bitrate_meaning": "video",
        "internet_play": false, "max_bitrate": 0, "max_resolution": "none",
        "public_address": "", "udp_batching": "off", "remote_install": true, "remote_uninstall": true});
    for (key, value) in stage_b.as_object().unwrap() {
        expected[key] = value.clone();
    }
    assert_eq!(got, expected);
    let fail = |e: &str| json!({"ok": false, "error": e, "code": "value-invalid"});
    assert_eq!(
        host.op(json!({"type": "set-preferences", "port": "1"}))
            .await,
        fail("Invalid preference type.")
    );
    assert_eq!(
        host.op(json!({"type": "set-preferences", "fps": 75})).await,
        fail("Frame rate must be 30, 60, 90 or 120 FPS.")
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        fixture,
        "a refused patch writes nothing"
    );
    assert_eq!(host.op(json!({"type": "set-preferences", "port": 50000, "host_name": "Den", "fec_enabled": true})).await, json!({"ok": true}));
    let text = fs::read_to_string(&path).unwrap();
    let changed: Vec<(&str, &str)> = fixture
        .lines()
        .zip(text.lines())
        .filter(|(a, b)| a != b)
        .collect();
    assert_eq!(
        changed,
        [
            ("name=GamingPc", "name=Den"),
            ("port=49188", "port=50000"),
            ("fec=false", "fec=true")
        ]
    );
    assert_eq!(text.lines().count(), fixture.lines().count());
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        host.op(json!({"type": "get-preferences"})).await["port"],
        50000
    );
    host.shutdown().await.unwrap();
}

/// Read-only: a copy of the live `streaming.ini` parses, validates and renders back to the
/// same bytes. The live file is only read (its bytes and mtime are compared before and after).
#[test]
fn live_streaming_ini_copy_parses_without_touching_the_live_file() {
    // Opt-in: it reads the owner's live profile.
    if std::env::var_os("MYGS_TEST_LIVE_PROFILE").is_none_or(|v| v != "1") {
        eprintln!("live profile test skipped; set MYGS_TEST_LIVE_PROFILE=1 to run it");
        return;
    }
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let live = Path::new(&home).join(".config/kytyps5/streaming/streaming.ini");
    let Ok(before) = fs::read(&live) else {
        eprintln!("no live streaming.ini; skipped");
        return;
    };
    let mtime = live.metadata().unwrap().modified().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("streaming.ini");
    fs::write(&copy, &before).unwrap();
    let prefs = Preferences::read(&copy).unwrap();
    assert_eq!(prefs.problem(), None, "{prefs:?}");
    let text = String::from_utf8(before.clone()).unwrap();
    assert_eq!(
        prefs.render(&text),
        text,
        "rendering unchanged preferences changes nothing"
    );
    prefs.write(&copy).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), before);
    assert_eq!(fs::read(&live).unwrap(), before);
    assert_eq!(live.metadata().unwrap().modified().unwrap(), mtime);
}

#[tokio::test(flavor = "multi_thread")]
async fn supervision_reload_restart_and_shutdown_order() {
    let port = free_udp_port();
    let mut host = started(true, Some(prefs_with_port(port))).await;
    let status = host.wait_state("Ready", Duration::from_secs(20)).await;
    assert_eq!(status["port"], port);
    assert_eq!(
        status["clients"],
        json!([{"uuid": PHONE, "name": "Phone", "paired_at": 1_700_000_000_000_u64}])
    );
    assert_eq!(status["hid"], json!({"controller_slots": 4}));
    assert_eq!(status["session"], "No game running · choose a game in MyGS");
    assert_eq!(
        host.op(json!({"type": "native-status"})).await["configured"]["compositor_binary"],
        "/stub/gamescope"
    );
    // init ran once (host.json absent), configure wrote the preferences in.
    let config: Value =
        serde_json::from_slice(&fs::read(host.native().join("host.json")).unwrap()).unwrap();
    // Dual-stack where the machine has IPv6, IPv4 only where it does not.
    let bind = config["bind"].as_str().unwrap();
    assert!(
        bind == format!("[::]:{port}") || bind == format!("0.0.0.0:{port}"),
        "{bind}"
    );
    assert_eq!(config["name"], "Test Host");
    assert_eq!(config["integration"]["api_socket"], json!(host.api()));
    assert_eq!(host.native().metadata().unwrap().mode() & 0o777, 0o700);
    // A next-launch change reloads.
    let reply = host
        .op(json!({"type": "set-preferences", "fps": 120}))
        .await;
    assert_eq!(
        reply,
        json!({"ok": true, "deferred": true, "restart_required": false})
    );
    assert!(
        host.events().iter().any(|e| e == &format!("reload {bind}")),
        "{:?}",
        host.events()
    );
    // A streamed game defers the restart an endpoint change needs.
    fs::write(host.profile.join("stub-running"), "a".repeat(64)).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        host.op(json!({"type": "status"})).await["stream_game_running"],
        true
    );
    let port2 = free_udp_port();
    let reply = host
        .op(json!({"type": "set-preferences", "port": port2}))
        .await;
    assert_eq!(
        reply,
        json!({"ok": true, "deferred": true, "restart_required": true})
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        host.events().iter().filter(|e| *e == "start").count(),
        1,
        "restart waits for the game"
    );
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while host.events().iter().filter(|e| *e == "start").count() < 2 {
        assert!(
            Instant::now() < deadline,
            "never restarted: {:?}",
            host.events()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let status = host.wait_state("Ready", Duration::from_secs(10)).await;
    assert_eq!(status["port"], port2);
    let events = host.events();
    let first_exit = events.iter().position(|e| e == "exit").unwrap();
    assert_eq!(&events[first_exit - 1], "shutdown", "{events:?}");
    host.shutdown().await.unwrap();
    assert_eq!(
        host.events().iter().rev().take(2).collect::<Vec<_>>(),
        [&"exit".to_string(), &"shutdown".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_changed_while_hosting_starts_reaches_the_worker() {
    let port = free_udp_port();
    let prefs = Some(prefs_with_port(port));
    // The held start may take its time on a busy machine.
    let timing = Timing {
        start_timeout: Duration::from_secs(60),
        ..timing()
    };
    let mut host = sockets_up(start_timed(fixture(), true, prefs, Some("hold"), timing)).await;
    let mode = host.profile.join("stub-mode");
    let deferred = json!({"ok": true, "deferred": true});
    // The worker runs, so this start has read the preferences. The same value again is no
    // reason for another start.
    host.wait_starts(1).await;
    let set = |port: u16| json!({"type": "set-preferences", "port": port});
    assert_eq!(host.op(set(port)).await, deferred);
    fs::write(&mode, "").unwrap();
    host.wait_state("Ready", Duration::from_secs(20)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(host.starts(), 1, "{:?}", host.events());
    // A restart that waits the same way gets another port.
    fs::write(&mode, "hold").unwrap();
    host.op(set(free_udp_port())).await;
    host.wait_starts(2).await;
    let last = free_udp_port();
    assert_eq!(host.op(set(last)).await, deferred);
    fs::write(&mode, "").unwrap();
    host.wait_starts(3).await;
    let status = host.wait_state("Ready", Duration::from_secs(20)).await;
    assert_eq!(status["port"], last);
    host.shutdown().await.unwrap();
}

/// A launch holds the worker longer than a reload waits for its reply.
#[tokio::test(flavor = "multi_thread")]
async fn a_setting_changed_while_the_worker_is_busy_is_saved_and_a_new_port_applies_after() {
    let timing = Timing {
        management_timeout: Duration::from_secs(5),
        ..timing()
    };
    let prefs = Some(prefs_with_port(free_udp_port()));
    let mut host = sockets_up(start_timed(fixture(), true, prefs, None, timing)).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    let mode = host.profile.join("stub-mode");
    fs::write(&mode, "busy").unwrap();
    let port = free_udp_port();
    assert_eq!(
        host.op(json!({"type": "set-preferences", "port": port}))
            .await,
        json!({"ok": true, "deferred": true})
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(host.starts(), 1, "the launch is not interrupted");
    fs::write(&mode, "").unwrap();
    host.wait_starts(2).await;
    let status = host.wait_state("Ready", Duration::from_secs(20)).await;
    assert_eq!(status["port"], port);
    host.shutdown().await.unwrap();
}

/// Host start downloads no GOG or Amazon tools; their sign-in asks for them first.
/// The host lists only Steam, Epic, GOG and Amazon.
#[tokio::test(flavor = "multi_thread")]
async fn store_tools_wait_for_the_sign_in() {
    let mut host = started(false, None).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    for store in ["gog", "amazon"] {
        loop {
            let reply = host
                .op(json!({"type": "store.sign-in", "store": store, "input": {"input": "start"}}))
                .await;
            if reply["error"]["code"] == "store-support-required" {
                break;
            }
            assert!(Instant::now() < deadline, "{store}: {reply}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    let available = host.op(json!({"type": "stores.available"})).await;
    // Ubisoft, EA and Rockstar are no longer stores, in Settings or anywhere else.
    let ids: Vec<&str> = available["result"]["stores"]
        .as_array()
        .unwrap()
        .iter()
        .map(|store| store["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["steam", "epic", "gog", "amazon"], "{available}");
    let list = host.op(json!({"type": "store.list"})).await.to_string();
    for gone in ["\"ubisoft\"", "\"ea\"", "\"rockstar\""] {
        assert!(!list.contains(gone), "{list}");
    }
    for gone in ["stores.add", "stores.remove"] {
        let reply = host.op(json!({"type": gone, "store": "gog"})).await;
        assert_ne!(reply["ok"], true, "{gone}: {reply}");
    }
    for store in available["result"]["stores"].as_array().unwrap() {
        if ["gog", "amazon"].contains(&store["id"].as_str().unwrap()) {
            assert_eq!(store["content"], "missing", "{available}");
        }
    }
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    assert!(
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|job| job["store"] != "gog" && job["store"] != "amazon"),
        "{jobs}"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stubborn_worker_gets_sigterm_then_sigkill() {
    let port = free_udp_port();
    let mut host = started(true, Some(prefs_with_port(port))).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    fs::write(host.profile.join("stub-mode"), "stubborn").unwrap();
    let pid = fs::read_to_string(host.profile.join("stub-pid"))
        .unwrap()
        .trim()
        .to_owned();
    let started_at = Instant::now();
    host.shutdown().await.unwrap();
    let elapsed = started_at.elapsed();
    // A catalog reload that lands after Ready sends the worker a config `reload`.
    assert_eq!(
        host.events()
            .iter()
            .filter(|e| *e != "start" && !e.starts_with("reload "))
            .cloned()
            .collect::<Vec<_>>(),
        ["shutdown", "sigterm"]
    );
    // management shutdown wait (0.6 s) then SIGTERM grace (0.6 s), then SIGKILL.
    assert!(elapsed >= Duration::from_millis(1200), "{elapsed:?}");
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists()
            || fs::read_to_string(format!("/proc/{pid}/stat"))
                .unwrap_or_default()
                .contains(") Z "),
        "worker survived"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_worker_is_retried_with_backoff_then_recovers() {
    let port = free_udp_port();
    let mut host = start_with(true, Some(prefs_with_port(port)), Some("fail"));
    let mut starts = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    while starts.len() < 4 {
        assert!(Instant::now() < deadline, "only {} starts", starts.len());
        let n = host.events().iter().filter(|e| *e == "start").count();
        if n > starts.len() {
            starts.push(Instant::now());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Between attempts the host reports the failure.
    let status = host.wait_state("Error", Duration::from_secs(5)).await;
    assert!(
        status["error"].as_str().unwrap().contains("exited"),
        "{status}"
    );
    // 200 ms, 400 ms, 800 ms (capped) between attempts, plus start overhead (configure runs
    // the real myhost, so only the lower bounds are checked; the doubling itself is the
    // `backoff_doubles_from_five_to_sixty_seconds` unit test).
    let gaps: Vec<Duration> = starts.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        gaps[0] >= Duration::from_millis(150)
            && gaps[1] >= Duration::from_millis(350)
            && gaps[2] >= Duration::from_millis(700),
        "{gaps:?}"
    );
    fs::remove_file(host.profile.join("stub-mode")).unwrap();
    host.wait_state("Ready", Duration::from_secs(20)).await;
    host.shutdown().await.unwrap();
}

/// Start a host again on the profile of one that was shut down. A host process that forks in
/// the same test binary can hold a copy of the singleton lock until its exec, so a start that
/// loses that race ("already running") is repeated.
async fn restarted(host: Host) -> Host {
    let Host { mut f, .. } = host;
    for _ in 0..50 {
        let mut next = start_on(f, true, None, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if next.control().exists() && next.api().exists() {
                return next;
            }
            if next.task.as_ref().unwrap().is_finished() {
                break;
            }
            assert!(Instant::now() < deadline, "sockets never appeared");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let result = next.task.take().unwrap().await.unwrap();
        assert_eq!(
            result.unwrap_err().to_string(),
            "MyGS host is already running"
        );
        f = next.f;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the host never started again");
}

fn worker_starts(host: &Host) -> usize {
    host.events().iter().filter(|e| *e == "start").count()
}

fn prefs_text(host: &Host) -> String {
    fs::read_to_string(host.profile.join("streaming.ini")).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn hosting_disable_stops_streaming_keeps_library_and_local_play() {
    let port = free_udp_port();
    let mut host = started(true, Some(prefs_with_port(port))).await;
    let status = host.wait_state("Ready", Duration::from_secs(20)).await;
    assert_eq!(status["hosting_enabled"], true);
    assert_eq!(
        host.op(json!({"type": "hosting.disable"})).await,
        json!({"ok": true, "hosting": false})
    );
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (
            &status["state"],
            &status["hosting_enabled"],
            &status["native"]
        ),
        (&json!("Stopped"), &json!(false), &json!({}))
    );
    let events = host.events();
    assert_eq!(
        &events[events.len() - 2..],
        ["shutdown", "exit"],
        "{events:?}"
    );
    assert!(prefs_text(&host).contains("hosting_enabled=false"));
    // No restart and no backoff restart while disabled, and a preference change that would
    // start an idle worker does not either.
    assert_eq!(
        host.op(json!({"type": "set-preferences", "fps": 120}))
            .await["ok"],
        true
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(worker_starts(&host), 1, "{:?}", host.events());
    assert_eq!(host.op(json!({"type": "status"})).await["state"], "Stopped");
    // Library routes keep answering.
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    assert_eq!(code, 200);
    assert!(
        serde_json::from_slice::<Value>(&body).unwrap()["games"]
            .as_array()
            .is_some_and(|games| !games.is_empty())
    );
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    // Local play still starts and stops (through a fake compositor, as the local test does).
    let compositor = host.f.base.join("local-compositor");
    fs::write(
        &compositor,
        b"#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&compositor, fs::Permissions::from_mode(0o755)).unwrap();
    let config = mygs_host::HostConfig {
        compositor_binary: compositor,
        ..Default::default()
    };
    let config_path = host.native().join("host.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600)).unwrap();
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let doom = rom_hash(b"local:doom");
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": doom}))
            .await,
        json!({"ok": true, "game": doom})
    );
    assert_eq!(
        host.op(json!({"type": "status"})).await["local_game_running"],
        true
    );
    assert_eq!(
        host.op(json!({"type": "stop-game"})).await,
        json!({"ok": true})
    );
    assert_eq!(worker_starts(&host), 1);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn hosting_enable_restarts_worker() {
    // The owner left hosting off: the host comes up Stopped, and enable starts the worker.
    let port = free_udp_port();
    let mut host = started(
        true,
        Some(format!(
            "{}\n[host]\nhosting_enabled=false\n",
            prefs_with_port(port)
        )),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (&status["state"], &status["hosting_enabled"]),
        (&json!("Stopped"), &json!(false))
    );
    assert_eq!(worker_starts(&host), 0);
    assert_eq!(
        host.op(json!({"type": "hosting.enable"})).await,
        json!({"ok": true, "hosting": true})
    );
    let status = host.wait_state("Ready", Duration::from_secs(20)).await;
    assert_eq!(status["hosting_enabled"], true);
    assert_eq!(worker_starts(&host), 1);
    // Enabling again changes nothing.
    assert_eq!(
        host.op(json!({"type": "hosting.enable"})).await,
        json!({"ok": true, "hosting": true})
    );
    assert_eq!(
        host.op(json!({"type": "hosting.disable"})).await,
        json!({"ok": true, "hosting": false})
    );
    assert_eq!(
        host.op(json!({"type": "hosting.enable"})).await,
        json!({"ok": true, "hosting": true})
    );
    host.wait_state("Ready", Duration::from_secs(20)).await;
    assert_eq!(worker_starts(&host), 2, "{:?}", host.events());
    assert!(prefs_text(&host).contains("hosting_enabled=true"));
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn hosting_disabled_survives_restart() {
    let port = free_udp_port();
    let mut host = started(true, Some(prefs_with_port(port))).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    assert_eq!(
        host.op(json!({"type": "hosting.disable"})).await,
        json!({"ok": true, "hosting": false})
    );
    host.shutdown().await.unwrap();
    let mut host = restarted(host).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (&status["state"], &status["hosting_enabled"]),
        (&json!("Stopped"), &json!(false))
    );
    assert_eq!(worker_starts(&host), 1, "{:?}", host.events());
    // The owner turns it back on and the next start keeps it on.
    host.op(json!({"type": "hosting.enable"})).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    host.shutdown().await.unwrap();
    let mut host = restarted(host).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn hosting_disable_is_refused_while_a_game_is_streamed() {
    let port = free_udp_port();
    let mut host = started(true, Some(prefs_with_port(port))).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    fs::write(host.profile.join("stub-running"), "a".repeat(64)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while host.op(json!({"type": "status"})).await["stream_game_running"] != true {
        assert!(Instant::now() < deadline, "stub never reported the game");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        host.op(json!({"type": "hosting.disable"})).await,
        json!({"ok": false, "error": "Finish the streamed game before turning hosting off"})
    );
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (&status["state"], &status["hosting_enabled"]),
        (&json!("Ready"), &json!(true))
    );
    assert!(!prefs_text(&host).contains("hosting_enabled=false"));
    assert_eq!(worker_starts(&host), 1);
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        host.op(json!({"type": "hosting.disable"})).await,
        json!({"ok": true, "hosting": false})
    );
    host.shutdown().await.unwrap();
}

/// A fake `mygs-steam-helper` whose install takes three seconds and stops on a cancel.
fn steam_helper(path: &Path) {
    fs::write(path, r#"#!/usr/bin/env python3
import sys,json,time,queue,threading
lines=queue.Queue()
def read():
 for line in sys.stdin: lines.put(line)
 lines.put(None)
threading.Thread(target=read,daemon=True).start()
held=[]
def reply(r,**out): print(json.dumps({'id':r['id'],**out}),flush=True)
while (line:=held.pop(0) if held else lines.get()) is not None:
 r=json.loads(line);op=r['operation'];p=r['payload']
 if op=='status': out={'available':True,'authenticated':False,'steam_id':None,'display_name':None,'error':None}
 elif op=='install':
  # Like the real helper, a cancel of this request (a pause) ends it unfinished. The run
  # outlasts the host's one-second gaming check, so a game that starts with it pauses it.
  end=time.monotonic()+3;cancelled=False
  while not cancelled and (left:=end-time.monotonic())>0:
   try: other=lines.get(timeout=left)
   except queue.Empty: break
   if other is None: sys.exit(0)
   c=json.loads(other)
   cancelled=c['operation']=='cancel' and c['payload'].get('request_id')==r['id']
   if cancelled: reply(c,ok=True,result={})
   else: held.append(other)
  if cancelled:
   reply(r,ok=False,error='Download paused');continue
  out={'app_id':p['appId'],'title':'Fixture','installed':True,'install_path':p['installDir'],'platform':'linux','install_size':0}
 else: out={}
 print(json.dumps({'id':r['id'],'ok':True,'result':out}),flush=True)
"#).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

async fn steam_job(host: &Host) -> Value {
    let reply = host.op(json!({"type": "jobs.list"})).await;
    reply["jobs"]
        .as_array()
        .expect("job list")
        .iter()
        .find(|job| job["store"] == "steam")
        .cloned()
        .unwrap_or(Value::Null)
}

/// Downloads run in the host: the desktop only forwards. Preferences and a Steam
/// install go through `control.sock`; the install waits while the host streams a game and
/// finishes after the requesting client disconnected without reading its reply.
#[tokio::test(flavor = "multi_thread")]
async fn store_operations_run_in_the_host_and_outlive_the_client() {
    let f = fixture();
    steam_helper(&f.base.join("steam-helper.py"));
    let games = f.base.join("games");
    let port = free_udp_port();
    let mut host = sockets_up(start_on(f, true, Some(prefs_with_port(port)), None)).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    let defaults =
        json!({"parallelDownloads": 3, "pauseWhileGaming": true, "automaticUpdates": false});
    assert_eq!(
        host.op(json!({"type": "downloads.preferences.get"})).await,
        json!({"ok": true, "result": defaults})
    );
    let chosen =
        json!({"parallelDownloads": 2, "pauseWhileGaming": true, "automaticUpdates": false});
    assert_eq!(
        host.op(json!({"type": "downloads.preferences.save", "preferences": chosen}))
            .await,
        json!({"ok": true, "result": chosen})
    );
    assert_eq!(
        host.op(json!({"type": "downloads.preferences.get"})).await["result"],
        chosen
    );
    assert!(host.f.base.join("downloads/state.json").is_file());
    assert_eq!(
        host.op(json!({"type": "downloads.preferences.save", "preferences": {}}))
            .await,
        store_failed("Choose a parallel download count")
    );
    assert_eq!(
        host.op(json!({"type": "steam.status", "hostId": "remote"}))
            .await,
        store_failed("Steam accounts and downloads are managed on this device only")
    );
    assert_eq!(
        host.op(json!({"type": "steam.nope"})).await,
        store_failed("Unknown Steam action")
    );

    for removed in ["storage.overview", "storage.clear", "epic.runtime-jobs"] {
        assert_eq!(
            host.op(json!({"type": removed})).await,
            json!({"ok": false, "error": "unknown-request"}),
            "{removed}"
        );
    }
    assert_eq!(
        host.op(json!({"type": "steam.downloads"})).await,
        store_failed("Unknown Steam action")
    );

    // A streamed game holds downloads.
    fs::write(host.profile.join("stub-running"), "a".repeat(64)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while host.op(json!({"type": "status"})).await["stream_game_running"] != true {
        assert!(Instant::now() < deadline, "stub never reported the game");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    {
        use tokio::io::AsyncWriteExt;
        let mut client = tokio::net::UnixStream::connect(host.control())
            .await
            .unwrap();
        let request =
            json!({"type": "store.install", "store": "steam", "game": "620", "location": games});
        client
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        // The desktop goes away without reading the reply.
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let job = loop {
        let job = steam_job(&host).await;
        if !job.is_null() {
            break job;
        }
        assert!(
            Instant::now() < deadline,
            "the install never reached the host"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(job["game_id"], "steam:620");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let held = steam_job(&host).await;
    assert_ne!(held["phase"]["state"], "completed", "{held}");
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let job = steam_job(&host).await;
        if job["phase"]["state"] == "completed" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the install never finished: {job}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The same job is a registry record on `jobs.list`, kept on disk under the data folder.
    let listed = host.op(json!({"type": "jobs.list"})).await;
    let records = listed["jobs"].as_array().unwrap();
    assert_eq!(records.len(), 1, "{listed}");
    assert_eq!(records[0]["id"], job["id"]);
    assert_eq!(records[0]["store"], "steam");
    assert_eq!(records[0]["game_id"], "steam:620");
    assert_eq!(records[0]["phase"], json!({"state": "completed"}));
    assert_eq!(listed["summary"]["active"], 0);
    assert_eq!(listed["summary"]["bytes_per_second"], 0);
    assert!(listed["summary"].get("free_space").is_some());
    let id = job["id"].as_str().unwrap();
    assert!(
        mygs_library::layout::data(&host.f.base.join("data"))
            .join(format!("jobs/{id}.json"))
            .is_file()
    );
    assert!(!host.f.base.join("steam/jobs.json").exists());
    assert_eq!(
        host.op(json!({"type": "jobs.pause", "id": "missing"}))
            .await["ok"],
        false
    );
    assert_eq!(
        host.op(json!({"type": "jobs.clear", "id": id})).await,
        json!({"ok": true})
    );
    assert!(
        host.op(json!({"type": "jobs.list"})).await["jobs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    host.shutdown().await.unwrap();
}

fn phone() -> TrustedClient {
    TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: PHONE.into(),
        name: "Phone".into(),
    }
}

/// Paired clients start and manage downloads through `/mygs/v1/jobs`. Only a
/// request that carries a client is served, and no reply names a host path.
#[tokio::test(flavor = "multi_thread")]
async fn paired_clients_manage_downloads_through_job_routes() {
    use mygs_host::host_daemon::locations::{Location, Locations};
    let f = fixture();
    steam_helper(&f.base.join("steam-helper.py"));
    let location = f.base.join("games-a");
    fs::create_dir_all(&location).unwrap();
    fs::create_dir_all(mygs_library::layout::data(&f.base.join("data"))).unwrap();
    Locations {
        entries: vec![Location {
            path: location.clone(),
            default: true,
        }],
        ..Default::default()
    }
    .save(&mygs_library::layout::data(&f.base.join("data")).join("locations.json"))
    .unwrap();
    let port = free_udp_port();
    let mut host = sockets_up(start_on(f, true, Some(prefs_with_port(port)), None)).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    let client = json!({"id": PHONE, "name": "Phone"});
    let call = |method: &str, path: &str, body: Value| json!({"method": method, "path": path, "body": body, "client": client});
    let post = |path: &str, body: Value| call("POST", path, body);

    // No client: refused, whatever the route.
    for request in [
        json!({"method": "GET", "path": "/mygs/v1/jobs"}),
        json!({"method": "POST", "path": "/mygs/v1/jobs/install", "body": {"store": "steam", "id": "620"}}),
        json!({"method": "POST", "path": "/mygs/v1/jobs/pause", "body": {"id": "x"}}),
    ] {
        let (status, _, body) = host.api_call(request).await;
        assert_eq!(status, 400);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error": "bad-client"})
        );
    }
    let (status, _, _) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/jobs", "client": {"id": "nope"}}))
        .await;
    assert_eq!(status, 400);
    let (status, _, _) = host
        .api_call(call("POST", "/mygs/v1/jobs", json!({})))
        .await;
    assert_eq!(status, 405);
    let (status, _, _) = host
        .api_call(call("GET", "/mygs/v1/jobs/install", json!(null)))
        .await;
    assert_eq!(status, 405);
    assert_eq!(
        host.api_call(call("GET", "/mygs/v1/jobs/other", json!(null)))
            .await
            .0,
        404
    );

    // Bad bodies and locations the host does not have.
    for body in [
        json!({"store": "nostore", "id": "620"}),
        json!({"store": "steam"}),
        json!({"store": "steam", "id": "6 20"}),
        json!({"store": "steam", "id": "620", "extra": 1}),
        json!({"store": "steam", "id": "620", "location": 7}),
    ] {
        let (status, _, _) = host
            .api_call(post("/mygs/v1/jobs/install", body.clone()))
            .await;
        assert_eq!(status, 400, "{body}");
    }
    let (status, _, body) = host
        .api_call(post(
            "/mygs/v1/jobs/install",
            json!({"store": "steam", "id": "620", "location": "/etc"}),
        ))
        .await;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"error": "unknown-location"})
    );

    // A streamed game holds the download, so the job stays where the test can manage it.
    fs::write(host.profile.join("stub-running"), "a".repeat(64)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while host.op(json!({"type": "status"})).await["stream_game_running"] != true {
        assert!(Instant::now() < deadline, "stub never reported the game");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (status, _, body) = host
        .api_call(post(
            "/mygs/v1/jobs/install",
            json!({"store": "steam", "id": "620", "location": location}),
        ))
        .await;
    let reply: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, 200, "{reply}");
    assert_eq!(
        reply.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["id"]
    );
    let id = reply["id"].as_str().unwrap().to_owned();
    // The job is in the host registry, installing under the chosen location.
    let record = host.op(json!({"type": "jobs.list"})).await["jobs"][0].clone();
    assert_eq!(record["id"], json!(id));
    assert!(
        Path::new(record["payload"]["request"]["installDir"].as_str().unwrap())
            .starts_with(location.join("Steam"))
    );
    // A second install of the same game is refused with the host's own message.
    let (status, _, body) = host
        .api_call(post(
            "/mygs/v1/jobs/install",
            json!({"store": "steam", "id": "620"}),
        ))
        .await;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&body));
    // A `kinds` body lists only those kinds (and counts only them).
    for (kinds, count) in [(json!(["download"]), 1), (json!(["cloud_upload"]), 0)] {
        let (status, _, body) = host
            .api_call(call("GET", "/mygs/v1/jobs", json!({"kinds": kinds})))
            .await;
        assert_eq!(status, 200);
        let reply: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(reply["jobs"].as_array().unwrap().len(), count, "{reply}");
    }
    let (status, _, _) = host
        .api_call(call("GET", "/mygs/v1/jobs", json!({"kinds": "download"})))
        .await;
    assert_eq!(status, 400);

    let list = async |host: &Host| {
        let (status, _, body) = host
            .api_call(call("GET", "/mygs/v1/jobs", json!(null)))
            .await;
        assert_eq!(status, 200);
        let text = String::from_utf8(body).unwrap();
        // Nothing of the host's file system but the chosen location.
        let rest = text.replace(location.to_str().unwrap(), "");
        assert!(!rest.contains(host.f.base.to_str().unwrap()), "{text}");
        assert!(!text.contains("payload"), "{text}");
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let listed = list(&host).await;
    assert_eq!(listed["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(listed["jobs"][0]["id"], json!(id));
    assert_eq!(listed["jobs"][0]["game_id"], "steam:620");
    assert!(listed["summary"].get("active").is_some());

    let (status, _, _) = host
        .api_call(post("/mygs/v1/jobs/pause", json!({"id": "missing"})))
        .await;
    assert_eq!(status, 404);
    let (status, _, _) = host
        .api_call(post("/mygs/v1/jobs/pause", json!({"id": id})))
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        list(&host).await["jobs"][0]["phase"],
        json!({"state": "paused_by_user"})
    );
    let (status, _, _) = host
        .api_call(post("/mygs/v1/jobs/resume", json!({"id": id})))
        .await;
    assert_eq!(status, 200);
    assert_ne!(
        list(&host).await["jobs"][0]["phase"],
        json!({"state": "paused_by_user"})
    );
    let (status, _, _) = host
        .api_call(post(
            "/mygs/v1/jobs/cancel",
            json!({"id": id, "keepData": "yes"}),
        ))
        .await;
    assert_eq!(status, 400);
    let (status, _, _) = host
        .api_call(post(
            "/mygs/v1/jobs/cancel",
            json!({"id": id, "keepData": true}),
        ))
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        list(&host).await["jobs"][0]["phase"],
        json!({"state": "cancelled"})
    );
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn api_resolve_and_session_runtime_through_the_worker_client() {
    if isolated_steam_client("api_resolve_and_session_runtime_through_the_worker_client") {
        return;
    }
    // A legacy adapter still declares native frames in its plan.
    let f = fixture();
    fs::write(f.data.join("mode"), "native-frames").unwrap();
    fs::write(
        f.data.join("plan.json"),
        json!({"native_frames": true}).to_string(),
    )
    .unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let portal_id = sha256_hex("steam:620");
    let portal = host.f.base.join("Steam/steamapps/common/Portal 2");
    // The worker's own client code against this api.sock.
    let game = launch_resolver::resolve_with_target(&host.api(), &phone(), &portal_id, None)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&game).unwrap(),
        json!({"process_visibility": "host_steam", "id": portal_id, "name": "Portal 2",
        "executable": portal.join("portal2.sh"), "args": ["-novid"], "cwd": portal,
        "env": {"MYGS_STEAM_INSTALL_PATH":portal,"MYGS_STEAM_BACKEND":"hybrid","SteamAppId": "620", "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT": "0x054c/0x0ce6,0x054c/0x0df2,0x054c/0x09cc,0x057e/0x2009,0x045e/0x0b13,0x045e/0x028e,0x1234/0x5678"}})
    );
    // Error surface.
    let call = |path: &str, body: Value, client: Value| json!({"method": "POST", "path": path, "body": body, "client": client});
    let phone_json = json!({"id": PHONE, "name": "Phone"});
    let cases = [
        (
            call(
                "/mygs/internal/resolve-local-launch",
                json!({"game": portal_id}),
                phone_json.clone(),
            ),
            403,
            "invalid-local-owner",
        ),
        (
            call(
                "/mygs/internal/resolve-launch",
                json!({"game": "c".repeat(64)}),
                phone_json.clone(),
            ),
            404,
            "invalid-launch",
        ),
        (
            call(
                "/mygs/internal/resolve-launch",
                json!({"nope": 1}),
                phone_json.clone(),
            ),
            400,
            "bad-body",
        ),
        (
            call(
                "/mygs/internal/resolve-launch",
                json!({"game": portal_id, "stream_target": {"width": 3, "height": 2, "fps": 60}}),
                phone_json.clone(),
            ),
            400,
            "bad-body",
        ),
        (
            call(
                "/mygs/internal/resolve-launch",
                json!({"game": portal_id, "extra": 1}),
                phone_json.clone(),
            ),
            400,
            "bad-body",
        ),
        (
            call(
                "/mygs/internal/resolve-launch",
                json!({"game": 7}),
                phone_json.clone(),
            ),
            404,
            "invalid-launch",
        ),
        (
            call(
                "/mygs/internal/resolve-launch",
                json!({"game": portal_id}),
                json!({"id": "not-a-uuid", "name": "x"}),
            ),
            400,
            "bad-client",
        ),
        (
            json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": portal_id}}),
            400,
            "bad-client",
        ),
        (
            call(
                "/mygs/internal/resolve-launch",
                json!({"game": "x".repeat(20000)}),
                phone_json.clone(),
            ),
            413,
            "body-too-large",
        ),
        (
            json!({"method": "GET", "path": "/mygs/internal/resolve-launch", "client": phone_json}),
            405,
            "method-not-allowed",
        ),
        (
            json!({"method": "GET", "path": "/mygs/internal/resolve-launch", "client": {"id": "bad"}}),
            405,
            "method-not-allowed",
        ),
        (
            call(
                "/mygs/internal/session-runtime",
                json!({"state": "starting"}),
                phone_json.clone(),
            ),
            400,
            "invalid-runtime",
        ),
        (
            json!({"method": "POST", "path": "/mygs/internal/session-runtime", "client": phone_json}),
            400,
            "bad-body",
        ),
        (
            call(
                "/mygs/internal/session-runtime",
                json!([1]),
                phone_json.clone(),
            ),
            400,
            "bad-body",
        ),
        (
            call(
                "/mygs/internal/resolve-local-launch",
                json!("x"),
                phone_json.clone(),
            ),
            400,
            "bad-body",
        ),
        (
            call("/mygs/internal/elsewhere", json!({}), phone_json.clone()),
            404,
            "not-found",
        ),
        (
            json!({"method": "GET", "path": "/mygs/v1/games/abc/settings"}),
            404,
            "not-found",
        ),
        (
            json!({"method": "GET", "path": "/mygs/v1/games/abc/settings", "client": {"id": "bad"}}),
            400,
            "bad-client",
        ),
        (
            // The per-game alias routes are gone for every game (milestone 7).
            json!({"method": "GET", "path": format!("/mygs/v1/games/{}/settings", mygs_library::sha256_hex("steam:620"))}),
            404,
            "not-found",
        ),
        (
            json!({"method": "PUT", "path": format!("/mygs/v1/games/{PS5}/settings"), "body": {"x": "x".repeat(20000)}}),
            404,
            "not-found",
        ),
        (
            json!({"method": "PUT", "path": format!("/mygs/v1/games/{PS5}/settings"), "body": [1]}),
            404,
            "not-found",
        ),
        (
            json!({"method": "POST", "path": "/mygs/v1/host/metrics"}),
            405,
            "method-not-allowed",
        ),
        (
            json!({"method": "GET", "path": "/nowhere"}),
            404,
            "not-found",
        ),
    ];
    for (request, status, code) in cases {
        let (got, _, body) = host.api_call(request.clone()).await;
        assert_eq!(
            (got, String::from_utf8(body).unwrap()),
            (status, json!({"error": code}).to_string()),
            "{request}"
        );
    }
    // host/metrics: the daemon's shape (keys and value types), whatever this machine can read.
    let (code, header, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/host/metrics"}))
        .await;
    assert_eq!(
        (code, header["content_type"].as_str()),
        (200, Some("application/json"))
    );
    let golden: Value =
        serde_json::from_str(include_str!("fixtures/daemon-host-metrics.json")).unwrap();
    assert_shape_within(
        &serde_json::from_slice(&body).unwrap(),
        &golden["body"],
        "$",
    );
    // The size cap does not apply to GET library routes.
    let (code, _, _) = host
        .api_call(
            json!({"method": "GET", "path": "/mygs/v1/library", "body": {"x": "x".repeat(20000)}}),
        )
        .await;
    assert_eq!(code, 200);
    // The worker reads the session plan, and old capture values still resolve.
    {
        use mygs_host::CaptureMethod;
        use mygs_host::resolver::{DaemonResolver, LaunchRequest, LaunchResolver, SessionKind};
        let resolver = DaemonResolver(&host.api());
        let client = phone();
        let request = |game_id, capture| LaunchRequest {
            client: &client,
            game_id,
            target: None,
            local: false,
            capture,
            launch_action: None,
            runtime_runner_id: None,
        };
        let steam = resolver
            .resolve(request(&portal_id, CaptureMethod::Streamscope))
            .await
            .unwrap();
        assert_eq!(
            (steam.session.kind, steam.session.native_frames),
            (SessionKind::store("steam"), false)
        );
        let (_, _, raw) = host
            .api_call(call(
                "/mygs/internal/resolve-launch",
                json!({"game": portal_id, "capture": "direct"}),
                phone_json.clone(),
            ))
            .await;
        let mut reply: Value = serde_json::from_slice(&raw).unwrap();
        let trace = reply["session"]["applied"]
            .as_object_mut()
            .unwrap()
            .remove("_mygs_launch_log")
            .unwrap();
        assert!(mygs_library::log::LaunchTimeline::from_context(&trace).is_some());
        assert_eq!(
            reply["session"],
            json!({"kind": "steam", "native_frames": false, "controllers": [], "applied":{"steam_install_path":host.f.base.join("Steam/steamapps/common/Portal 2"),"steam_backend":"hybrid","steam_client_owned":true,
                // The store route carries its resolved standard display output (milestone 4).
                "display.resolution":"1280x720","display.fps":60,"display.hdr":false}})
        );
        let ext = ext_id("a");
        for capture in [
            None,
            Some("auto"),
            Some("compositor"),
            Some("compositor_gpu"),
            Some("direct"),
            Some("future"),
        ] {
            let mut body = json!({"game": ext});
            if let Some(capture) = capture {
                body["capture"] = json!(capture);
            }
            let (status, _, raw) = host
                .api_call(call(
                    "/mygs/internal/resolve-launch",
                    body,
                    phone_json.clone(),
                ))
                .await;
            assert_eq!(status, 200, "{capture:?}");
            let (_, session) =
                launch_resolver::parse_resolved(serde_json::from_slice(&raw).unwrap()).unwrap();
            let session = session.unwrap();
            assert_eq!(session.kind, SessionKind::Extension);
            assert_eq!(
                session.standard_capture(false),
                mygs_runners::standard::Capture::Gamescope
            );
            assert!(!session.native_frames);
            let params: Value = serde_json::from_slice(
                &fs::read(host.f.data.join("last-plan-params.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(params["capture"], "gamescope");
        }
        // The local route still refuses a paired remote client.
        let (code, _, _) = host
            .api_call(call(
                "/mygs/internal/resolve-local-launch",
                json!({"game": portal_id}),
                phone_json.clone(),
            ))
            .await;
        assert_eq!(code, 403);
        // The daemon keeps only the last resolution per client: resolve Portal 2 again for
        // the `starting` check below.
        resolver
            .resolve(request(&portal_id, CaptureMethod::Streamscope))
            .await
            .unwrap();
    }
    // Admission through the worker's RuntimeContext.
    let integration = mygs_host::IntegrationConfig {
        api_socket: host.api(),
        management_socket: host.runtime.join("unused.sock"),
        local_game_lock: host.runtime.join("kytyps5/emulator.lock"),
    };
    let context = RuntimeContext::new(&integration, phone(), &game).unwrap();
    context.prepare().await.unwrap();
    let second = RuntimeContext::new(&integration, phone(), &game).unwrap();
    assert_eq!(second.prepare().await.unwrap_err().to_string(), "host-busy");
    let claim = context.notify("claim").await.unwrap();
    assert_eq!(
        claim,
        json!({"ok": true, "local_game_lock": host.runtime.join("kytyps5/emulator.lock")})
    );
    assert!(
        context
            .notify("acquired")
            .await
            .unwrap_err()
            .to_string()
            .contains("409")
    );
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(host.runtime.join("kytyps5/emulator.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    context.notify("acquired").await.unwrap();
    context.wait_acquired().await.unwrap();
    assert!(
        context
            .notify("spawned")
            .await
            .unwrap_err()
            .to_string()
            .contains("409"),
        "spawned is local only"
    );
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (&status["stream_game_running"], &status["session"]),
        (&json!(true), &json!("Starting game…"))
    );
    // The library shows the reserved game as running for every scope.
    let (code, _, body) = host.api_call(json!({"method": "GET", "path": "/mygs/v1/library", "client": {"id": PHONE, "name": "Phone"}})).await;
    assert_eq!(code, 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    let entry = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == portal_id)
        .unwrap()
        .clone();
    assert_eq!(
        (
            &entry["running"],
            &entry["local_running"],
            &library["pc_busy"],
            &library["profile"]
        ),
        (&json!(true), &json!(false), &json!(true), &json!("device"))
    );
    assert!(
        context
            .clear()
            .await
            .unwrap_err()
            .to_string()
            .contains("lifetime lock is still held"),
        "a reported exit cannot release admission while the owned fixture still holds its lifetime"
    );
    drop(lock);
    // A child another test forks holds a copy of the dropped lock until it execs: retry.
    let deadline = Instant::now() + Duration::from_secs(30);
    while let Err(e) = context.clear().await {
        assert!(Instant::now() < deadline, "{e:#}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        host.op(json!({"type": "status"})).await["stream_game_running"],
        false
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn api_session_hand_over_moves_the_runtime_to_the_new_client() {
    let mut host = sockets_up(start_on(jobs_fixture(), false, None, None)).await;
    let mut context = fixture_runtime(&host, &ext_id("a")).await;
    let old = context.clone();
    let to = TrustedClient {
        id: "44444444-5555-4666-8777-888888888888".into(),
        name: "TV".into(),
        ..phone()
    };
    context.prepare().await.unwrap();
    context.notify("claim").await.unwrap();
    assert!(context.hand_over(to.clone()).await.is_err());
    assert_eq!(context.client, old.client);
    let guard = fs::OpenOptions::new()
        .write(true)
        .open(&context.local_game_lock)
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(guard.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    context.notify("acquired").await.unwrap();

    let request = context.runtime_request("ready");
    let mut mismatched = request.clone();
    mismatched.client_id = to.id.clone();
    let mut wrong_token = request.clone();
    wrong_token.reservation_token = "0".repeat(64);
    for (client, request, expected_status, code) in [
        (&to, request, 400, "invalid-runtime"),
        (&old.client, mismatched, 400, "invalid-runtime"),
        (&old.client, wrong_token, 409, "runtime-mismatch"),
    ] {
        let (status, _, body) = host
            .api_call(json!({
                "method": "POST",
                "path": "/mygs/internal/session-hand-over",
                "client": old.client,
                "body": {"client": client, "request": request, "to": to},
            }))
            .await;
        assert_eq!(status, expected_status);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error": code})
        );
    }

    context.hand_over(to.clone()).await.unwrap();
    assert_eq!(context.client, to);
    assert_eq!(context.notify("ready").await.unwrap()["acquired"], true);
    assert!(old.notify("ready").await.is_err());
    drop(guard);
    // A child another test forks holds a copy of the dropped lock until it execs: retry.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match context.notify("closed").await {
            Ok(reply) => break assert_eq!(reply, json!({"ok": true})),
            Err(e) => assert!(Instant::now() < deadline, "{e:#}"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    host.shutdown().await.unwrap();
}

/// The adapter hears `session.started` and `session.ended` for its own games only.
#[tokio::test(flavor = "multi_thread")]
async fn the_adapter_hears_when_a_session_starts_and_ends() {
    let mut host = started(false, None).await;
    let integration = mygs_host::IntegrationConfig {
        api_socket: host.api(),
        management_socket: host.runtime.join("unused.sock"),
        local_game_lock: host.runtime.join("kytyps5/emulator.lock"),
    };
    let calls = host.f.data.join("session-calls.jsonl");
    let lines = || -> Vec<Value> {
        fs::read_to_string(&calls)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let wait = |count: usize| async move {
        let deadline = Instant::now() + Duration::from_secs(30);
        while lines().len() < count {
            assert!(Instant::now() < deadline, "no call {count}: {:?}", lines());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    // The other game is a local one: a Steam game would need a Steam client.
    for (id, expect_calls) in [(PS5.to_owned(), true), (sha256_hex("local:doom"), false)] {
        let game = launch_resolver::resolve_with_target(&host.api(), &phone(), &id, None)
            .await
            .unwrap();
        let context = RuntimeContext::new(&integration, phone(), &game).unwrap();
        context.prepare().await.unwrap();
        context.notify("claim").await.unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(host.runtime.join("kytyps5/emulator.lock"))
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        context.notify("acquired").await.unwrap();
        context.wait_acquired().await.unwrap();
        if expect_calls {
            wait(1).await;
            assert_eq!(
                lines()[0],
                json!({"method": "session.started", "params": {"game": PS5, "session": context.session_id}})
            );
        }
        drop(lock);
        // A child another test forks holds a copy of the dropped lock until it execs: retry.
        let deadline = Instant::now() + Duration::from_secs(30);
        while let Err(e) = context.clear().await {
            assert!(Instant::now() < deadline, "{e:#}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if expect_calls {
            wait(2).await;
            assert_eq!(
                lines()[1],
                json!({"method": "session.ended", "params": {"game": PS5, "session": context.session_id}})
            );
        } else {
            // Two ticks later a non-extension game still left no line.
            tokio::time::sleep(Duration::from_millis(2500)).await;
            assert_eq!(lines().len(), 2, "{:?}", lines());
        }
    }
    host.shutdown().await.unwrap();
}

/// Milestone 7: the `/mygs/v1/games/<id>/...` aliases and the paired extension settings route
/// answer `not-found`; the marks route and the library stay.
/// Desktop streaming has no switch and stays off: no Desktop entry
/// and no start, whatever a device's record or an older preference says.
#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_entry_stays_off_for_every_device() {
    let mut host = started(false, None).await;
    let desktop = mygs_host::host_library::desktop::GAME_ID;
    // The worker sends the device's record with each request; `allowed` is an access switch
    // an older host stored in it, which nothing reads now.
    let record =
        |allowed: bool| json!({"id": PHONE, "name": "Phone", "access": {"desktop": allowed}});
    let library_of =
        |client: Value| json!({"method": "GET", "path": "/mygs/v1/library", "client": client});
    let start_of = |client: Value| json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": desktop}, "client": client});
    let (library, start) = (library_of(record(true)), start_of(record(true)));
    let listed = |body: Vec<u8>| {
        serde_json::from_slice::<Value>(&body).unwrap()["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|game| game["id"] == desktop)
    };
    let refusal = |(status, _, body): (u64, Value, Vec<u8>)| {
        let error = serde_json::from_slice::<Value>(&body).unwrap()["error"].clone();
        (status, error)
    };
    // Off by default: no entry, and a start looks like an unknown game.
    assert!(!listed(host.api_call(library.clone()).await.2));
    assert_eq!(
        refusal(host.api_call(start.clone()).await),
        (404, json!("invalid-launch"))
    );
    // A paired device reaches neither the permission nor the switch.
    let permission = json!({"id": PHONE, "access": {"desktop": true}});
    for path in ["/mygs/v1/desktop/permission", "/mygs/v1/devices.set-access"] {
        let call =
            json!({"method": "POST", "path": path, "body": permission, "client": record(false)});
        assert_eq!(host.api_call(call).await.0, 404, "{path}");
    }
    // The preference an older app wrote changes nothing, also for an allowed device.
    let on = json!({"type": "set-preferences", "desktop_streaming": true});
    assert_eq!(host.op(on).await["ok"], true);
    for client in [record(true), record(false)] {
        assert!(!listed(host.api_call(library_of(client.clone())).await.2));
        assert_eq!(
            refusal(host.api_call(start_of(client)).await),
            (404, json!("invalid-launch"))
        );
    }
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_alias_routes_are_gone_and_marks_stay() {
    let mut host = started(false, None).await;
    let phone = json!({"id": PHONE, "name": "Phone"});
    let call = |method: &str, path: String, body: Option<Value>| {
        let mut c = json!({"method": method, "path": path, "client": phone});
        if let Some(b) = body {
            c["body"] = b;
        }
        c
    };
    for (method, path) in [
        ("GET", format!("/mygs/v1/games/{PS5}/settings")),
        ("GET", format!("/mygs/v1/games/{PS5}/cheats")),
        ("GET", format!("/mygs/v1/games/{PS5}/trophies")),
        ("GET", format!("/mygs/v1/games/{PS5}/content")),
        ("POST", format!("/mygs/v1/games/{PS5}/cheats/remote/fetch")),
        ("GET", "/mygs/v1/extensions/testemu/settings".to_owned()),
    ] {
        let body = (method != "GET").then(|| json!({}));
        let (code, _, reply) = host.api_call(call(method, path.clone(), body)).await;
        assert_eq!(
            (code, serde_json::from_slice::<Value>(&reply).unwrap()),
            (404, json!({"error": "not-found"})),
            "{method} {path}"
        );
    }
    let (code, _, _) = host
        .api_call(call(
            "PUT",
            format!("/mygs/v1/games/{PS5}/marks"),
            Some(json!({"favorite": true})),
        ))
        .await;
    assert_eq!(code, 200);
    let (code, _, body) = host
        .api_call(call("GET", "/mygs/v1/library".into(), None))
        .await;
    assert_eq!(code, 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    let ps5 = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == PS5)
        .unwrap();
    assert_eq!(ps5["capabilities"], json!([]));
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn library_routes_and_reloads_through_the_fake_extension() {
    let mut host = started(false, None).await;
    put(&host.f.data, "schema.json", json!([
        {"key": "hdr", "type": "bool", "label": "HDR", "scope": "both", "location": "player", "default": false}
    ]).to_string().as_bytes());
    let get = |path: String| json!({"method": "GET", "path": path});
    let (code, header, body) = host.api_call(get("/mygs/v1/library".into())).await;
    assert_eq!(
        (code, header["content_type"].as_str()),
        (200, Some("application/json"))
    );
    let library: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        library.get("profile").is_none(),
        "PC scope without a client"
    );
    let ids: Vec<&str> = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&PS5) && ids.contains(&ext_id("a").as_str()),
        "{ids:?}"
    );
    let (code, header, body) = host.api_call(get(format!("/mygs/v1/art/{PS5}/icon"))).await;
    assert_eq!((code, body.as_slice()), (200, PNG));
    let etag = header["etag"].as_str().unwrap().to_owned();
    let (code, _, body) = host.api_call(json!({"method": "GET", "path": format!("/mygs/v1/art/{PS5}/icon"), "if_none_match": etag})).await;
    assert_eq!((code, body.len()), (304, 0));
    // A valid client is touched on every route.
    let clients = host.profile.join("clients");
    assert!(!clients.join(PHONE).exists());
    let (code, _, _) = host.api_call(json!({"method": "GET", "path": "/mygs/v1/library", "client": {"id": PHONE, "name": "Phone"}})).await;
    assert_eq!(code, 200);
    let touched: Value =
        serde_json::from_slice(&fs::read(clients.join(PHONE).join("client.json")).unwrap())
            .unwrap();
    assert_eq!(touched["name"], "Phone");
    assert!(
        touched["last_seen"].as_str().unwrap().ends_with('Z'),
        "{touched}"
    );
    // The marks route: let in as a `/mygs/v1` route and asked before the game routes.
    let marks = |method: &str, id: &str, body: Value| json!({"method": method, "path": format!("/mygs/v1/games/{id}/marks"), "body": body});
    let favorite = json!({"favorite": true});
    for (request, expected) in [
        (
            marks("GET", PS5, Value::Null),
            (405, json!({"error": "method-not-allowed"})),
        ),
        (
            marks("PUT", &"c".repeat(64), favorite.clone()),
            (404, json!({"error": "unknown-game"})),
        ),
        (
            marks("PUT", PS5, favorite),
            (200, json!({"favorite": true, "hidden": false})),
        ),
    ] {
        let (code, _, body) = host.api_call(request.clone()).await;
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!((code, body), expected, "{request}");
    }
    let (_, _, body) = host.api_call(get("/mygs/v1/library".into())).await;
    let marked: Value = serde_json::from_slice(&body).unwrap();
    let games = marked["games"].as_array().unwrap();
    let astro = games.iter().find(|g| g["id"] == PS5).unwrap();
    assert_eq!(
        (&astro["favorite"], &astro["hidden"]),
        (&json!(true), &json!(false))
    );
    // A Kyty.ini change is read on the next reload: dropping the recipes makes Portal 2
    // not ready.
    let portal_ready = |library: &Value| {
        library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == sha256_hex("steam:620"))
            .unwrap()["launch_ready"]
            .clone()
    };
    assert_eq!(portal_ready(&library), true);
    let ini = fs::read_to_string(&host.f.inputs.launcher_ini).unwrap();
    let without: String = ini
        .lines()
        .filter(|l| !l.starts_with("steam_recipes"))
        .map(|l| format!("{l}\n"))
        .collect();
    fs::write(&host.f.inputs.launcher_ini, without).unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library"})).await,
        json!({"ok": true})
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, _, body) = host.api_call(get("/mygs/v1/library".into())).await;
        if portal_ready(&serde_json::from_slice(&body).unwrap()) == false {
            break;
        }
        assert!(Instant::now() < deadline, "Kyty.ini change not picked up");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The explicit completion barrier must expose the new snapshot immediately.
    let local = host.f.inputs.local_games.clone();
    put(&host.f.base, "quake/quake", b"#!/bin/sh\n");
    chmod(&host.f.base.join("quake/quake"), "755");
    fs::write(&local, json!({"games": [{"key": "quake", "name": "Quake", "executable": host.f.base.join("quake/quake"), "cwd": host.f.base.join("quake")}]}).to_string()).unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let (_, _, body) = host.api_call(get("/mygs/v1/library".into())).await;
    assert!(
        String::from_utf8_lossy(&body).contains("Quake"),
        "reload replied before the new game was visible"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn local_game_start_and_stop() {
    if isolated_steam_client("local_game_start_and_stop") {
        return;
    }
    let mut host = started(false, None).await;
    // The display fixture records argv and executes only the owned fake game.
    // It never starts a real compositor or touches the owner's display.
    let compositor = host.f.base.join("local-compositor");
    // Like Streamscope it reports the game's window, unless `.hidden` lies beside it.
    fs::write(
        &compositor,
        br#"#!/bin/bash
if [ "$1" = --mygs-probe-ready-events ]; then echo mygs-ready-events-v1; exit; fi
printf '%s\n' "$@" > "$0.argv"
while [ "$1" != -- ]; do shift; done
shift
[ -e "$0.hidden" ] || echo "mapped window=2 pid=$$ appid=0" >&"$MYGS_EVENT_FD"
exec "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&compositor, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(host.native()).unwrap();
    let config = mygs_host::HostConfig {
        compositor_binary: compositor.clone(),
        ..Default::default()
    };
    let config_path = host.native().join("host.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(host.f.base.join("local-display"), b"").unwrap();
    // Doom keeps running until it is stopped.
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let doom = rom_hash(b"local:doom");
    let reply = host.op(json!({"type": "start-local-game", "game": doom, "stream_target": {"width": 1920, "height": 1080, "fps": 60}})).await;
    assert_eq!(reply, json!({"ok": true, "game": doom}), "{reply}");
    let argv_path = compositor.with_extension("argv");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !argv_path.exists() {
        assert!(
            Instant::now() < deadline,
            "local display fixture did not run"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The compositor's word that the window is there: long before the 10 s without a signal.
    let deadline = Instant::now() + Duration::from_secs(4);
    while host.op(json!({"type": "status"})).await["local_game_stage"] != "playing" {
        assert!(Instant::now() < deadline, "its window was not noticed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let argv = fs::read_to_string(argv_path).unwrap();
    let args: Vec<_> = argv.lines().collect();
    assert!(args.windows(2).any(|v| v == ["-W", "1920"]), "{args:?}");
    assert!(args.windows(2).any(|v| v == ["-H", "1080"]), "{args:?}");
    assert!(args.windows(2).any(|v| v == ["-r", "60"]), "{args:?}");
    let identity = fs::read_to_string(host.profile.join("local/identity")).unwrap();
    assert!(mygs_host::feature::is_uuid(&identity));
    let local_client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: identity.clone(),
        name: "This host".into(),
    };
    let (_, local_plan) = launch_resolver::resolve_local_planned(
        &host.api(),
        &local_client,
        &sha256_hex("steam:620"),
        None,
        Some("cloud-local"),
    )
    .await
    .unwrap();
    let local_plan =
        local_plan.expect("local Steam launches retain their source and Cloud metadata");
    assert_eq!(
        local_plan.kind,
        mygs_host::resolver::SessionKind::store("steam")
    );
    assert_eq!(
        local_plan.applied["steam_install_path"],
        json!(host.f.base.join("Steam/steamapps/common/Portal 2"))
    );
    assert_eq!(local_plan.applied["cloud_action"], "cloud-local");
    // A local launch that names no display target still wears the game's identity.
    assert_eq!(
        local_plan.applied["_mygs_game_identity"]["title"],
        "Portal 2"
    );
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (
            &status["local_game_running"],
            &status["local_game_id"],
            &status["local_game_title"],
            &status["session"]
        ),
        (
            &json!(true),
            &json!(doom),
            &json!("Doom"),
            &json!("Local: Doom")
        )
    );
    assert_eq!(status["stream_game_running"], false);
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": doom}))
            .await,
        json!({"ok": false, "message": "A game already owns this host.", "error": {"category": "conflict", "code": "host-busy", "message": "A game already owns this host."}})
    );
    // The local owner may resolve local launches, nobody may resolve streamed ones as it.
    let owner = json!({"id": identity, "name": "This PC"});
    let (code, _, _) = host.api_call(json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": doom}, "client": owner})).await;
    assert_eq!(code, 403);
    let (_, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    let library: Value = serde_json::from_slice(&body).unwrap();
    let entry = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == doom)
        .unwrap()
        .clone();
    assert_eq!(
        (
            &entry["local_running"],
            &entry["running"],
            &library["pc_busy"]
        ),
        (&json!(true), &json!(false), &json!(true))
    );
    assert_eq!(
        host.op(json!({"type": "stop-game"})).await,
        json!({"ok": true})
    );
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (
            &status["local_game_running"],
            &status["local_game_id"],
            &status["local_game_error"]
        ),
        (&json!(false), &json!(""), &json!("")),
        "{status}"
    );
    // A start that names no display plays in Streamscope too: full screen, at the host's own
    // screen size.
    let argv_path = compositor.with_extension("argv");
    fs::remove_file(&argv_path).unwrap();
    let reply = host
        .op(json!({"type": "start-local-game", "game": doom}))
        .await;
    assert_eq!(reply, json!({"ok": true, "game": doom}), "{reply}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !argv_path.exists() {
        assert!(Instant::now() < deadline, "the host did not wrap the game");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let argv = fs::read_to_string(&argv_path).unwrap();
    let args: Vec<_> = argv.lines().collect();
    // This machine's screen, else 1920x1080.
    let (width, height) = mss_media::native_screen_size().unwrap_or((1920, 1080));
    let (width, height) = (width.to_string(), height.to_string());
    assert!(args.windows(2).any(|v| v == ["-W", &width]), "{args:?}");
    assert!(args.windows(2).any(|v| v == ["-H", &height]), "{args:?}");
    assert!(args.contains(&"-f"), "{args:?}");
    assert_eq!(
        host.op(json!({"type": "stop-game"})).await,
        json!({"ok": true})
    );
    // The game quits, but something of it takes three more seconds to go: it shows as closed at
    // once, everywhere, and Play waits for the rest instead of being refused.
    put(
        &host.f.base,
        "doom/doom",
        b"#!/bin/bash\n(trap '' TERM; for i in 1 2 3; do sleep 1; done) &\nsleep 1\nexit 0\n",
    );
    // Its window was never seen: closed, it does not go on as Starting game either.
    let hidden = compositor.with_extension("hidden");
    fs::write(&hidden, b"").unwrap();
    let start = json!({"type": "start-local-game", "game": doom});
    assert_eq!(host.op(start.clone()).await["ok"], true);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut status = host.op(json!({"type": "status"})).await;
    while status["local_game_running"] == true {
        assert!(Instant::now() < deadline, "{status}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        status = host.op(json!({"type": "status"})).await;
    }
    assert_eq!(status["local_game_id"], json!(doom), "it still clears up");
    assert_eq!(status["local_game_stage"], "playing", "{status}");
    assert!(status["running_game_id"].is_null(), "{status}");
    assert!(status["now_playing"]["game"].is_null(), "{status}");
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let reply = host.op(start).await;
    assert_eq!(reply, json!({"ok": true, "game": doom}), "{reply}");
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(status["local_game_running"], true, "{status}");
    assert_eq!(
        host.op(json!({"type": "stop-game"})).await,
        json!({"ok": true})
    );
    // A game that fails right away reports the launcher's error.
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexit 3\n");
    let reply = host
        .op(json!({"type": "start-local-game", "game": doom}))
        .await;
    // It spawned (then failed), so start succeeds; the failure shows in status.
    assert_eq!(reply["ok"], true, "{reply}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = host.op(json!({"type": "status"})).await;
        // Closed shows first; the error follows once the launcher ended.
        if status["local_game_error"] != "" {
            assert!(
                status["local_game_error"]
                    .as_str()
                    .unwrap()
                    .contains("unsuccessfully"),
                "{status}"
            );
            assert_eq!(status["local_game_running"], false);
            assert_eq!(status["state"], "Error");
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    host.shutdown().await.unwrap();
}

/// The real binary: environment scrub, singleton across processes, `shutdown`.
#[test]
fn binary_scrubs_kyty_variables_and_refuses_a_second_instance() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (home, run, profile) = (base.join("home"), base.join("run"), base.join("profile"));
    for d in [&home, &run, &profile] {
        fs::create_dir_all(d).unwrap();
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // A local game that records its environment.
    let game = base.join("envgame");
    fs::create_dir_all(&game).unwrap();
    fs::write(
        game.join("run"),
        format!("#!/bin/sh\nenv > '{}'\n", base.join("env.txt").display()),
    )
    .unwrap();
    fs::set_permissions(game.join("run"), fs::Permissions::from_mode(0o755)).unwrap();
    put(&home, ".config/mygs/local-games.json", json!({"games": [{"key": "env", "name": "Env", "executable": game.join("run"), "cwd": game}]}).to_string().as_bytes());
    let spawn = || {
        // Never the owner's data: a test host with it queued real jobs.
        mygs_host_in(&base)
            .args(["host"])
            .env("MYGS_HOST_TEST_LEGACY_PREFIX", "mygs-no-such-process")
            .current_dir(&base)
            .env("XDG_RUNTIME_DIR", &run)
            .env("MYGS_PROFILE_DIR", &profile)
            .env("MYGS_HOST_NO_AUTOSTART", "1")
            .env("KYTY_LEAK", "1")
            .env("TRACY_LEAK", "1")
            // The game runs in its own window, as the fixture backend's games do.
            .env("MYGS_LOCAL_PLAY", "own-window")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut first = spawn();
    let control = run.join(mygs_library::layout::SOCKETS).join("control.sock");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !control.exists() {
        assert!(Instant::now() < deadline, "host never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let second = spawn().wait_with_output().unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("MyGS host is already running"));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let op = |v: Value| {
        rt.block_on(async {
            serde_json::from_slice::<Value>(&wire::call(&control, &v).await.unwrap().1).unwrap()
        })
    };
    assert_eq!(op(json!({"type": "status"}))["state"], "Stopped");
    let reply = op(json!({"type": "start-local-game", "game": rom_hash(b"local:env")}));
    assert_eq!(reply["ok"], true, "{reply}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while op(json!({"type": "status"}))["local_game_running"] == true {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(50));
    }
    let env = fs::read_to_string(base.join("env.txt")).unwrap();
    assert!(
        !env.contains("KYTY_LEAK")
            && !env.contains("TRACY_LEAK")
            && !env.contains("MYGS_PROFILE_DIR"),
        "{env}"
    );
    assert!(
        env.contains("MSS_SESSION_RUNTIME="),
        "the game ran through the guard"
    );
    assert_eq!(op(json!({"type": "shutdown"})), json!({"ok": true}));
    assert!(first.wait().unwrap().success());
    assert!(!control.exists());
    // The upper-case default profile tree was never created.
    assert!(!home.join(".config/KytyPS5").exists());
}

/// Two concurrent starts: one wins, the other is refused, and the winner stays tracked.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_local_starts_launch_once() {
    let mut host = started(false, None).await;
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let doom = rom_hash(b"local:doom");
    let start = json!({"type": "start-local-game", "game": doom});
    let (a, b) = tokio::join!(host.op(start.clone()), host.op(start.clone()));
    let busy = json!({"ok": false, "message": "A game already owns this host.", "error": {"category": "conflict", "code": "host-busy", "message": "A game already owns this host."}});
    let won = json!({"ok": true, "game": doom});
    assert!(
        (a == won && b == busy) || (a == busy && b == won),
        "{a} {b}"
    );
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(
        (&status["local_game_running"], &status["local_game_id"]),
        (&json!(true), &json!(doom)),
        "{status}"
    );
    assert_eq!(
        host.op(json!({"type": "stop-game"})).await,
        json!({"ok": true})
    );
    assert_eq!(
        host.op(json!({"type": "status"})).await["local_game_running"],
        false
    );
    host.shutdown().await.unwrap();
}

/// Status polls racing local game exits never deadlock (the admission and local play locks
/// are never held together). A watchdog aborts the test binary if the host hangs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn status_polls_during_local_exits_do_not_deadlock() {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    std::thread::spawn({
        let done = done.clone();
        move || {
            // Only a real hang reaches this; a busy PC can take over a minute for 100 launches.
            std::thread::sleep(Duration::from_secs(300));
            if !done.load(std::sync::atomic::Ordering::SeqCst) {
                eprintln!("status_polls_during_local_exits_do_not_deadlock: host hung");
                std::process::abort();
            }
        }
    });
    let host = started(false, None).await;
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexit 0\n");
    let doom = rom_hash(b"local:doom");
    let host = std::sync::Arc::new(tokio::sync::Mutex::new(Some(host)));
    let (control, stop) = {
        let h = host.lock().await;
        (
            h.as_ref().unwrap().control(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
    };
    let mut pollers = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (control, stop) = (control.clone(), stop.clone());
        pollers.spawn(async move {
            let mut polls = 0u64;
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                wire::call(&control, &json!({"type": "status"}))
                    .await
                    .unwrap();
                polls += 1;
            }
            polls
        });
    }
    let op = |v: Value| {
        let control = control.clone();
        async move {
            serde_json::from_slice::<Value>(&wire::call(&control, &v).await.unwrap().1).unwrap()
        }
    };
    for round in 0..100 {
        let reply = op(json!({"type": "start-local-game", "game": doom})).await;
        assert_eq!(reply["ok"], true, "round {round}: {reply}");
        let deadline = Instant::now() + Duration::from_secs(20);
        while op(json!({"type": "status"})).await["local_game_running"] == true {
            assert!(
                Instant::now() < deadline,
                "round {round}: the game never ended"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let polls: u64 = pollers.join_all().await.into_iter().sum();
    assert!(polls > 0);
    let mut host = host.lock().await.take().unwrap();
    host.shutdown().await.unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Concurrent set-preferences calls all land: each is one read-modify-write.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_set_preferences_keep_every_update() {
    let mut host = started(false, None).await;
    let patches = [
        json!({"host_name": "Den"}),
        json!({"fps": 120}),
        json!({"bitrate": 30}),
        json!({"fec_enabled": true}),
        json!({"disconnect_grace": 45}),
        json!({"codec": "AV1"}),
        json!({"show_local": true}),
        json!({"port": 50001}),
    ];
    let mut set = tokio::task::JoinSet::new();
    for patch in patches.clone() {
        let control = host.control();
        set.spawn(async move {
            let mut request = patch;
            request["type"] = json!("set-preferences");
            serde_json::from_slice::<Value>(&wire::call(&control, &request).await.unwrap().1)
                .unwrap()
        });
    }
    for reply in set.join_all().await {
        assert_eq!(reply, json!({"ok": true}));
    }
    let got = host.op(json!({"type": "get-preferences"})).await;
    for patch in patches {
        let (key, value) = patch.as_object().unwrap().iter().next().unwrap();
        assert_eq!(&got[key], value, "{key}");
    }
    let leftovers: Vec<_> = fs::read_dir(&host.profile)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
    host.shutdown().await.unwrap();
}

/// A UDP port held by another socket stops hosting with the port error.
#[tokio::test(flavor = "multi_thread")]
async fn hosting_reports_a_busy_udp_port() {
    let held = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let mut host = started(true, Some(prefs_with_port(port))).await;
    let status = host.wait_state("Error", Duration::from_secs(10)).await;
    assert_eq!(
        status["error"],
        format!("UDP port {port} is already in use.")
    );
    assert!(
        host.events().is_empty(),
        "the worker never started: {:?}",
        host.events()
    );
    drop(held);
    host.shutdown().await.unwrap();
}

/// Live processes whose command line has `needle` (a zombie does not count).
fn processes_with(needle: &str) -> Vec<u32> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let zombie = fs::read_to_string(entry.path().join("stat"))
            .unwrap_or_default()
            .contains(") Z ");
        if !zombie
            && String::from_utf8_lossy(&cmdline)
                .replace('\0', " ")
                .contains(needle)
        {
            found.push(pid);
        }
    }
    found
}

async fn gone(needle: &str, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !processes_with(needle).is_empty() {
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

/// A `start-local-game` racing `shutdown` never leaves a launcher behind: either the start
/// is refused or `shutdown` terminates what it spawned.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_racing_a_local_start_leaves_no_launcher() {
    for delay_ms in [0u64, 3, 10, 25, 50, 90] {
        let mut host = started(false, None).await;
        put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
        let profile = host.profile.display().to_string();
        let start = {
            let control = host.control();
            let request = json!({"type": "start-local-game", "game": rom_hash(b"local:doom")});
            tokio::spawn(async move { wire::call(&control, &request).await })
        };
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        host.shutdown().await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(20), start).await;
        assert!(
            gone(&format!("local-launch {profile}"), Duration::from_secs(10)).await,
            "a launcher outlived the host (delay {delay_ms} ms)"
        );
    }
}

/// The host dying without a graceful stop (SIGKILL) takes its launcher with it.
#[tokio::test(flavor = "multi_thread")]
async fn launcher_does_not_outlive_a_killed_host() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (home, run, profile) = (base.join("home"), base.join("run"), base.join("profile"));
    for d in [&home, &run, &profile] {
        fs::create_dir_all(d).unwrap();
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let game = base.join("sleeper");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("run"), "#!/bin/sh\nexec sleep 60\n").unwrap();
    fs::set_permissions(game.join("run"), fs::Permissions::from_mode(0o755)).unwrap();
    put(&home, ".config/mygs/local-games.json", json!({"games": [{"key": "sleeper", "name": "Sleeper", "executable": game.join("run"), "cwd": game}]}).to_string().as_bytes());
    let mut host = mygs_host_in(&base)
        .args(["host"])
        .env("MYGS_HOST_TEST_LEGACY_PREFIX", "mygs-no-such-process")
        // Never a real compositor: the game runs in its own window.
        .env("MYGS_LOCAL_PLAY", "own-window")
        .current_dir(&base)
        .env("XDG_RUNTIME_DIR", &run)
        .env("MYGS_PROFILE_DIR", &profile)
        .env("MYGS_HOST_NO_AUTOSTART", "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let control = run.join(mygs_library::layout::SOCKETS).join("control.sock");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !control.exists() {
        assert!(Instant::now() < deadline, "host never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (_, body) = wire::call(
        &control,
        &json!({"type": "start-local-game", "game": rom_hash(b"local:sleeper")}),
    )
    .await
    .unwrap();
    let reply: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    let needle = format!("local-launch {}", profile.join("local").display());
    assert!(!processes_with(&needle).is_empty(), "the launcher runs");
    host.kill().unwrap();
    host.wait().unwrap();
    assert!(
        gone(&needle, Duration::from_secs(20)).await,
        "the launcher survived its host"
    );
}

/// A failed resolve forgets the client's last resolution (the `starting` check then fails),
/// and internal routes need only `client.id`.
#[tokio::test(flavor = "multi_thread")]
async fn failed_resolve_clears_the_last_resolution_and_the_name_is_optional() {
    if isolated_steam_client("failed_resolve_clears_the_last_resolution_and_the_name_is_optional") {
        return;
    }
    let mut host = sockets_up(start_on(fixture(), false, None, None)).await;
    let portal_id = sha256_hex("steam:620");
    let game = launch_resolver::resolve_with_target(&host.api(), &phone(), &portal_id, None)
        .await
        .unwrap();
    let integration = mygs_host::IntegrationConfig {
        api_socket: host.api(),
        management_socket: host.runtime.join("unused.sock"),
        local_game_lock: host.runtime.join("kytyps5/emulator.lock"),
    };
    let resolve = |game: String| json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": game}, "client": {"id": PHONE}});
    // No name: still a valid client.
    assert_eq!(host.api_call(resolve(portal_id.clone())).await.0, 200);
    // A failed attempt (unknown game) clears the entry the success above left.
    assert_eq!(host.api_call(resolve("c".repeat(64))).await.0, 404);
    let context = RuntimeContext::new(&integration, phone(), &game).unwrap();
    assert!(
        context
            .prepare()
            .await
            .unwrap_err()
            .to_string()
            .contains("400"),
        "starting needs a fresh resolution"
    );
    // So does one whose `game` is not a string, and an upper-case client id is accepted.
    assert_eq!(host.api_call(resolve(portal_id.clone())).await.0, 200);
    let not_a_string = json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": 5}, "client": {"id": PHONE}});
    assert_eq!(host.api_call(not_a_string).await.0, 404);
    assert!(
        context
            .prepare()
            .await
            .unwrap_err()
            .to_string()
            .contains("400"),
        "starting needs a fresh resolution"
    );
    let loud = json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": portal_id.clone()}, "client": {"id": PHONE.to_uppercase()}});
    assert_eq!(host.api_call(loud).await.0, 200);
    // A successful resolve makes `starting` work again.
    assert_eq!(host.api_call(resolve(portal_id)).await.0, 200);
    context.prepare().await.unwrap();
    context.clear().await.unwrap();
    host.shutdown().await.unwrap();
}

async fn until(limit: Duration, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const HOST_ENV: &str = "MYGS_HOST_DAEMON_STUB_HOST";

/// Child process of `host_process_exits_although_a_launcher_ignores_sigterm`: runs the daemon
/// like `myhost host` (own runtime, dropped after `run`) with a launcher that ignores
/// SIGTERM, a 1 s local deadline, and exits with 0 once the runtime is gone.
#[test]
fn stub_host_process() {
    let Some(report) = std::env::var_os(HOST_ENV).map(PathBuf::from) else {
        return;
    };
    let f = fixture();
    let (profile, runtime) = (f.base.join("profile"), f.base.join("run"));
    for d in [&profile, &runtime] {
        fs::create_dir_all(d).unwrap();
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let backend = f.base.join("backend");
    fs::write(
        &backend,
        format!(
            "#!/bin/sh\nif [ \"$1\" = local-launch ]; then\n  echo $$ > \"$2/../launcher-pid\"\n  trap '' TERM\n  exec sleep 300\nfi\nunset MYGS_LOCAL_PLAY\nexec '{}' \"$@\"\n",
            mygs_host_binary().display()
        ),
    )
    .unwrap();
    fs::set_permissions(&backend, fs::Permissions::from_mode(0o755)).unwrap();
    let options = Options {
        profile,
        runtime,
        backend,
        autostart: false,
        library: f.inputs.clone(),
        extension_timeouts: timeouts(),
        extension_secrets: std::sync::Arc::new(
            mygs_host::host_daemon::extension_secrets::MemorySecrets::default(),
        ),
        installer: offline_installer(),
        source_keys: vec![],
        built_in_source: None,
        image_fetch: std::sync::Arc::new(
            mygs_host::host_daemon::extension_sources::CurlImages::default(),
        ),
        timing: Timing {
            local_deadline: Duration::from_secs(1),
            ..timing()
        },
        legacy_process_prefix: Some("mygs-no-such-process".into()),
        steam_helper: None,
        network: false,
    };
    fs::write(&report, f.base.display().to_string()).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(host_daemon::run(options));
    drop(runtime);
    drop(f);
    std::process::exit(if result.is_ok() { 0 } else { 3 });
}

/// A launcher that ignores SIGTERM outlives `shutdown`'s deadline; the host process must
/// still exit (dropping its runtime waits for no launcher thread).
#[tokio::test(flavor = "multi_thread")]
async fn host_process_exits_although_a_launcher_ignores_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("base");
    /// Reaps the child on every path, including a failed assertion.
    struct Reaped(std::process::Child);
    impl Drop for Reaped {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = Reaped(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "stub_host_process",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(HOST_ENV, &report)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let base = loop {
        if let Some(base) = fs::read_to_string(&report)
            .ok()
            .map(PathBuf::from)
            .filter(|b| {
                b.join("run")
                    .join(mygs_library::layout::SOCKETS)
                    .join("control.sock")
                    .exists()
            })
        {
            break base;
        }
        assert!(Instant::now() < deadline, "the host never came up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let control = base
        .join("run")
        .join(mygs_library::layout::SOCKETS)
        .join("control.sock");
    put(&base, "doom/doom", b"#!/bin/sh\nexec sleep 300\n");
    // The launcher never reports `spawned`: the start fails at the 1 s deadline.
    let _ = wire::call(
        &control,
        &json!({"type": "start-local-game", "game": rom_hash(b"local:doom")}),
    )
    .await;
    // The launcher writes its pid on its own time, which can be after the start's 1 s deadline.
    let deadline = Instant::now() + Duration::from_secs(30);
    let pid: i32 = loop {
        if let Some(pid) = fs::read_to_string(base.join("profile/launcher-pid"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "the launcher never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "the launcher runs");
    let (_, body) = wire::call(&control, &json!({"type": "shutdown"}))
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"ok": true})
    );
    let mut exit = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if let Some(status) = child.0.try_wait().unwrap() {
            exit = Some(status);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let launcher_alive = unsafe { libc::kill(pid, 0) } == 0;
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let _ = fs::remove_dir_all(&base);
    assert!(launcher_alive, "the launcher ignored SIGTERM");
    assert!(
        exit.is_some_and(|s| s.success()),
        "the host process did not exit: {exit:?}"
    );
}

/// Every key of `got` exists in `golden` with the same JSON type (recursively); objects may omit keys.
fn assert_shape_within(got: &Value, golden: &Value, at: &str) {
    let kind = |v: &Value| match v {
        Value::Object(_) => "object",
        Value::String(_) => "string",
        Value::Number(_) => "number",
        Value::Bool(_) => "bool",
        Value::Array(_) => "array",
        Value::Null => "null",
    };
    assert_eq!(kind(got), kind(golden), "{at}");
    if let (Value::Object(g), Value::Object(f)) = (got, golden) {
        for (k, v) in g {
            let expected = f
                .get(k)
                .unwrap_or_else(|| panic!("{at}.{k} is not in the daemon shape"));
            assert_shape_within(v, expected, &format!("{at}.{k}"));
        }
    }
}

/// `extensions.list` and the read-only route against the reference adapter.
#[tokio::test(flavor = "multi_thread")]
async fn extension_list_route_and_settings() {
    let mut host = started(false, None).await;
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(list["ok"], true, "{list}");
    let ext = &list["extensions"][0];
    assert_eq!(
        (&ext["id"], &ext["name"], &ext["version"], &ext["status"]),
        (
            &json!("testemu"),
            &json!("Test"),
            &json!("1.0.0"),
            &json!("ready")
        )
    );
    assert_eq!(ext["roles"], json!(["emulator"]));
    assert!(ext.get("schema").is_none(), "{ext}");
    assert!(
        ext.get("values").is_none(),
        "the list never carries setting values"
    );
    // The route paired devices reach carries no host path.
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/extensions"}))
        .await;
    let routed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(code, 200);
    fn paths(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) if s.starts_with('/') => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|v| paths(v, out)),
            Value::Object(o) => o.values().for_each(|v| paths(v, out)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    paths(&routed, &mut found);
    assert!(
        found.is_empty(),
        "absolute paths in the route reply: {found:?}"
    );
    assert_eq!(
        list["extensions"][0], routed["extensions"][0],
        "the paired route and the control list agree"
    );
    assert_eq!(
        host.api_call(json!({"method": "POST", "path": "/mygs/v1/extensions"}))
            .await
            .0,
        405
    );
    let fail = |e: &str| json!({"ok": false, "error": e});
    // The protocol 1 settings ops are gone.
    assert_eq!(
        host.op(json!({"type": "extensions.settings.get", "id": "testemu"}))
            .await,
        fail("unknown-request")
    );
    assert_eq!(
        host.op(json!({"type": "extensions.bogus"})).await,
        fail("unknown-request")
    );
    host.shutdown().await.unwrap();
}

/// `page.get`, `page.set` and `page.run` through the control socket, as the local owner.
#[tokio::test(flavor = "multi_thread")]
async fn page_ops_read_write_and_run_through_the_control_socket() {
    let mut host = started(false, None).await;
    let page = host
        .op(json!({"type": "page.get", "extension": "testemu"}))
        .await;
    assert_eq!(page["ok"], true, "{page}");
    let rev = page["page"]["sections"][0]["revision"].clone();
    let set = host
        .op(
            json!({"type": "page.set", "extension": "testemu", "section": "test.general",
        "revision": rev, "values": {"folders": ["/games"]}}),
        )
        .await;
    assert_eq!(set["ok"], true, "{set}");
    let stale = host
        .op(
            json!({"type": "page.set", "extension": "testemu", "section": "test.general",
        "revision": rev, "values": {"speed": 2}}),
        )
        .await;
    // The test adapter keeps its values in memory: a second start would lose the first set.
    let starts = fs::read_to_string(host.f.data.join("starts")).unwrap_or_default();
    assert_eq!(
        stale["error"]["code"], "page-stale",
        "adapter starts {starts:?}: {stale}"
    );
    assert_eq!(
        host.op(json!({"type": "page.get", "game": "cd".repeat(32)}))
            .await["error"]["code"],
        "game-unknown"
    );
    assert_eq!(
        host.op(json!({"type": "page.get", "game": PS5, "extension": "testemu"}))
            .await["error"],
        "bad-body"
    );
    assert_eq!(
        host.op(
            json!({"type": "page.set", "extension": "testemu", "section": "test.general",
            "revision": rev, "values": {}})
        )
        .await["error"],
        "bad-body"
    );
    assert_eq!(
        host.op(
            json!({"type": "page.set", "extension": "testemu", "section": "test.general",
            "revision": rev, "values": {"speed": "x".repeat(17 * 1024)}})
        )
        .await["error"],
        "body-too-large"
    );
    put(
        &host.f.data,
        &format!("remote/{PS5}.json"),
        json!([{"id": "inf_health", "label": "Infinite health"}])
            .to_string()
            .as_bytes(),
    );
    let run = host
        .op(json!({"type": "page.run", "game": PS5, "item": "cheats.fetch"}))
        .await;
    assert_eq!(
        (run["ok"].clone(), run["message"].clone()),
        (json!(true), json!("Installed cheats.")),
        "{run}"
    );
    assert_eq!(
        host.op(json!({"type": "page.run", "game": PS5, "item": "launch.cheats"}))
            .await["error"]["code"],
        "item-unknown"
    );
    host.shutdown().await.unwrap();
}

/// How many sections the extension page of `testemu` has (`page.get` writes the page cache).
async fn page_sections(host: &Host) -> usize {
    let page = host
        .op(json!({"type": "page.get", "extension": "testemu"}))
        .await;
    page["page"]["sections"].as_array().map_or(0, Vec::len)
}

/// Whether the paired `/mygs/v1/extensions` route still lists `testemu`.
async fn listed(host: &Host) -> bool {
    let (_, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/extensions"}))
        .await;
    let list: Value = serde_json::from_slice(&body).unwrap();
    list["extensions"][0]["id"] == "testemu"
}

/// The cached page never describes another version: install and update drop it; `page.get
/// extension` writes it again.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_cache_follows_the_installed_version() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let cache = host.f.inputs.extensions.join("testemu/.page-cache.json");
    // The sockets open before the first library load, whose refresh writes the cache.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cache.is_file() {
        assert!(Instant::now() < deadline, "a refresh writes it");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(page_sections(&host).await > 0);

    host.op(json!({"type": "extensions.set_enabled", "id": "testemu", "enabled": false}))
        .await;
    publish_extension(&host.f.base, "testemu", "1.1.0");
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let r = host.agreed_op(json!({"type": "extensions.install", "url": "https://github.com/o/r", "commit": SHA, "confirm_runs_as_user": true})).await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(!cache.exists(), "an update drops the old version's cache");
    assert!(listed(&host).await, "the disabled update is still listed");

    let page = host
        .op(json!({"type": "page.get", "extension": "testemu"}))
        .await;
    assert_eq!(page["ok"], true, "{page}");
    assert!(cache.is_file(), "the page read writes the cache");
    host.shutdown().await.unwrap();
}

/// A repair of a disabled extension leaves neither the cached nor the in-memory old page.
#[tokio::test(flavor = "multi_thread")]
async fn repair_drops_the_page_of_a_disabled_extension() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let root = host.f.inputs.extensions.join("testemu");
    host.op(json!({"type": "extensions.set_enabled", "id": "testemu", "enabled": false}))
        .await;
    let page = host
        .op(json!({"type": "page.get", "extension": "testemu"}))
        .await;
    assert_eq!(page["ok"], true, "{page}");
    assert!(root.join(".page-cache.json").is_file());
    assert!(page_sections(&host).await > 0);
    let r = host.agreed_op(json!({"type": "extensions.install", "url": "https://github.com/o/r", "commit": SHA, "confirm_runs_as_user": true, "repair": true})).await;
    assert_eq!(r["ok"], true, "{r}");
    assert!(!root.join(".page-cache.json").exists());
    assert!(listed(&host).await);
    host.shutdown().await.unwrap();
}

/// Inspect shows the summary, install needs the confirmation and the inspected commit, and
/// remove keeps the data folder. The package comes from a local fixture, never the network.
#[tokio::test(flavor = "multi_thread")]
async fn extension_inspect_install_and_remove_from_a_fixture_package() {
    use std::sync::Arc;
    let f = fixture();
    let gh = publish_extension(&f.base, "newemu", "0.1.0");
    let installer = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(DirFetch(gh)),
        api: "fixture://api".into(),
        raw: "fixture://raw".into(),
        download_prefix: "fixture://".into(),
        ..Default::default()
    };
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    let url = "https://github.com/o/r";
    let fail = |e: &str| json!({"ok": false, "error": e});

    let inspected = host
        .op(json!({"type": "extensions.inspect", "url": url}))
        .await;
    assert_eq!(
        (&inspected["ok"], &inspected["runs_as_user"]),
        (&json!(true), &json!(true)),
        "{inspected}"
    );
    let s = &inspected["summary"];
    assert_eq!(
        (
            &s["id"],
            &s["name"],
            &s["version"],
            &s["commit"],
            &s["owner"],
            &s["repo"]
        ),
        (
            &json!("newemu"),
            &json!("Test"),
            &json!("0.1.0"),
            &json!(SHA),
            &json!("o"),
            &json!("r")
        )
    );
    assert_eq!(
        (
            &s["method"]["kind"],
            s["method"]["sha256"].as_str().map(str::len)
        ),
        (&json!("release"), Some(64))
    );
    assert_eq!(s["installed_version"], Value::Null);
    // Inspecting installs nothing.
    let ids = |list: &Value| {
        list["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&host.op(json!({"type": "extensions.list"})).await),
        ["testemu"]
    );

    assert_eq!(
        host.op(json!({"type": "extensions.inspect", "url": "https://example.com/o/r"}))
            .await["ok"],
        false
    );
    assert_eq!(
        host.op(json!({"type": "extensions.inspect"})).await,
        fail("Enter a repository URL.")
    );
    // Without the confirmation, or for another commit, nothing is installed.
    let no_confirm = host
        .agreed_op(json!({"type": "extensions.install", "url": url, "commit": SHA}))
        .await;
    assert_eq!(
        no_confirm,
        fail("Confirm that the emulator's code runs as your user.")
    );
    let mut stale = json!({"type": "extensions.install", "url": url, "confirm_runs_as_user": true});
    stale["agreed"] = host.agree(&stale).await;
    stale["agreed"]["commit"] = json!("f".repeat(40));
    let stale = host.op(stale).await;
    assert_eq!(stale["ok"], false);
    assert_eq!(stale["error"]["code"], "release-changed", "{stale}");
    // An older desktop reads the sentence.
    let sentence = stale["message"].as_str().unwrap();
    assert!(sentence.contains("changed since it was inspected"));
    assert_eq!(
        host.op(json!({"type": "extensions.install", "confirm_runs_as_user": true}))
            .await,
        fail("Inspect the emulator first.")
    );
    assert_eq!(
        ids(&host.op(json!({"type": "extensions.list"})).await),
        ["testemu"]
    );

    let installed = host.agreed_op(json!({"type": "extensions.install", "url": url, "commit": SHA, "confirm_runs_as_user": true})).await;
    assert_eq!(
        installed,
        json!({"ok": true, "id": "newemu", "version": "0.1.0"})
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(ids(&list), ["newemu", "testemu"]);
    assert_eq!(list["extensions"][0]["status"], "ready");
    let again = host
        .op(json!({"type": "extensions.inspect", "url": url}))
        .await;
    assert_eq!(again["summary"]["installed_version"], "0.1.0");

    // Remove drops the package and keeps the data.
    let root = host.f.inputs.extensions.clone();
    fs::write(root.join("newemu/data/save.bin"), b"keep").unwrap();
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "newemu"}))
            .await,
        json!({"ok": true})
    );
    assert_eq!(
        ids(&host.op(json!({"type": "extensions.list"})).await),
        ["testemu"]
    );
    assert_eq!(
        fs::read(root.join("newemu/data/save.bin")).unwrap(),
        b"keep"
    );
    assert!(
        !root.join("newemu/.current").exists()
            || fs::read_dir(root.join("newemu"))
                .unwrap()
                .flatten()
                .all(
                    |e| e.file_name() == "data" || e.file_name().to_string_lossy().starts_with('.')
                )
    );
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "../x"}))
            .await,
        fail("Unknown emulator.")
    );
    host.shutdown().await.unwrap();
}

/// The code of the refused `extensions.inspect` of a repository whose release reply `change`
/// edits, or removes with `None`.
async fn refused_inspect_code(change: impl FnOnce(&Path, Value) -> Option<Value>) -> Value {
    use std::sync::Arc;
    let f = fixture();
    let gh = publish_extension(&f.base, "newemu", "0.1.0");
    let release_path = gh.join("api/repos/o/r/releases/latest/_");
    let release: Value = serde_json::from_slice(&fs::read(&release_path).unwrap()).unwrap();
    match change(&gh, release) {
        Some(release) => fs::write(&release_path, release.to_string()).unwrap(),
        None => fs::remove_file(&release_path).unwrap(),
    }
    let installer = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(DirFetch(gh)),
        api: "fixture://api".into(),
        raw: "fixture://raw".into(),
        download_prefix: "fixture://".into(),
        ..Default::default()
    };
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    let reply = host
        .op(json!({"type": "extensions.inspect", "url": "https://github.com/o/r"}))
        .await;
    assert_eq!(reply["ok"], false, "{reply}");
    host.shutdown().await.unwrap();
    reply["error"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn inspect_of_a_repository_with_no_release_says_release_missing() {
    // Without a release the host reads the default branch; the manifest has no source build.
    let error = refused_inspect_code(|gh, _| {
        let repo = gh.join("api/repos/o/r");
        fs::write(repo.join("_"), r#"{"default_branch":"main"}"#).unwrap();
        fs::write(repo.join("releases?per_page=100/_"), "[]").unwrap();
        fs::create_dir_all(repo.join("commits/main")).unwrap();
        fs::write(repo.join("commits/main/_"), format!(r#"{{"sha":"{SHA}"}}"#)).unwrap();
        None
    })
    .await;
    assert_eq!(error["code"], "release-missing", "{error}");
    assert_eq!(error["category"], "unsupported");
}

#[tokio::test(flavor = "multi_thread")]
async fn inspect_of_a_release_without_a_package_says_release_package_missing() {
    let error = refused_inspect_code(|_, mut release| {
        release["assets"] = json!([]);
        Some(release)
    })
    .await;
    assert_eq!(error["code"], "release-package-missing", "{error}");
    assert_eq!(error["category"], "unsupported");
}

#[tokio::test(flavor = "multi_thread")]
async fn inspect_without_a_manifest_says_extension_manifest_missing() {
    let error = refused_inspect_code(|gh, release| {
        fs::remove_dir_all(gh.join(format!("raw/o/r/{SHA}/myextension.toml"))).unwrap();
        Some(release)
    })
    .await;
    assert_eq!(error["code"], "extension-manifest-missing", "{error}");
    assert_eq!(error["category"], "unsupported");
}

/// A read that fails for another reason than a missing file is not "no manifest".
#[tokio::test(flavor = "multi_thread")]
async fn inspect_with_an_unreadable_manifest_has_no_code() {
    let error = refused_inspect_code(|gh, release| {
        let manifest = gh.join(format!("raw/o/r/{SHA}/myextension.toml/_"));
        fs::remove_file(&manifest).unwrap();
        fs::create_dir(&manifest).unwrap();
        Some(release)
    })
    .await;
    let sentence = error.as_str().unwrap_or_default();
    assert!(
        sentence.starts_with("could not read myextension.toml"),
        "{error}"
    );
}

/// A release without any checksum is refused with the stable `release-checksum-missing` code.
#[tokio::test(flavor = "multi_thread")]
async fn extension_ops_report_a_missing_checksum_with_a_stable_code() {
    use std::sync::Arc;
    let f = fixture();
    let gh = publish_extension(&f.base, "newemu", "0.1.0");
    let release_path = gh.join("api/repos/o/r/releases/latest/_");
    let mut release: Value = serde_json::from_slice(&fs::read(&release_path).unwrap()).unwrap();
    release["assets"]
        .as_array_mut()
        .unwrap()
        .retain(|a| !a["name"].as_str().unwrap().ends_with(".sha256"));
    fs::write(&release_path, release.to_string()).unwrap();
    let installer = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(DirFetch(gh)),
        api: "fixture://api".into(),
        raw: "fixture://raw".into(),
        download_prefix: "fixture://".into(),
        ..Default::default()
    };
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    let url = "https://github.com/o/r";
    let inspected = host
        .op(json!({"type": "extensions.inspect", "url": url}))
        .await;
    assert_eq!(inspected["ok"], false, "{inspected}");
    assert_eq!(
        inspected["error"]["code"], "release-checksum-missing",
        "{inspected}"
    );
    let installed = host
        .op(json!({"type": "extensions.install", "url": url, "agreed": some_agreed(), "confirm_runs_as_user": true}))
        .await;
    assert_eq!(installed["ok"], false, "{installed}");
    assert_eq!(
        installed["error"]["code"], "release-checksum-missing",
        "{installed}"
    );
    assert_eq!(
        host.op(json!({"type": "extensions.list"})).await["extensions"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "nothing was installed"
    );
    host.shutdown().await.unwrap();
}

/// `extensions.install_local` installs a package tree from a folder with the checks of a
/// release install: the confirmation, the manifest, the adapter and its `hello`.
#[tokio::test(flavor = "multi_thread")]
async fn install_local_runs_the_same_checks_as_a_release() {
    let f = fixture();
    // The published release leaves its package tree in `fx-newemu/tree`.
    publish_extension(&f.base, "newemu", "0.1.0");
    let tree = f.base.join("fx-newemu/tree");
    let bad = f.base.join("bad-tree");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("myextension.toml"), "id = \"broken\"\n").unwrap();
    let silent = f.base.join("silent-tree");
    assert!(
        std::process::Command::new("cp")
            .arg("-R")
            .arg(&tree)
            .arg(&silent)
            .status()
            .unwrap()
            .success()
    );
    // An adapter that answers no `hello`.
    fs::write(silent.join("bin/adapter"), "#!/bin/sh\nexit 1\n").unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let root = host.f.inputs.extensions.clone();
    let path = |p: &Path| p.to_str().unwrap().to_owned();
    let local = |p: &Path| json!({"type": "extensions.install_local", "path": path(p), "confirm_runs_as_user": true});

    let unconfirmed = host
        .op(json!({"type": "extensions.install_local", "path": path(&tree)}))
        .await;
    assert_eq!(unconfirmed["ok"], false, "{unconfirmed}");
    assert_eq!(host.op(local(&bad)).await["ok"], false);
    let refused = host.op(local(&silent)).await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("adapter check failed"),
        "{refused}"
    );
    assert_eq!(
        host.op(json!({"type": "extensions.install_local", "path": "relative", "confirm_runs_as_user": true}))
            .await["ok"],
        false
    );
    assert!(!root.join("newemu/.current").exists());

    let installed = host.op(local(&tree)).await;
    assert_eq!(
        (&installed["ok"], &installed["id"], &installed["version"]),
        (&json!(true), &json!("newemu"), &json!("0.1.0")),
        "{installed}"
    );
    assert_eq!(installed["summary"]["method"]["kind"], "local");
    let list = host.op(json!({"type": "extensions.list"})).await;
    let entry = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "newemu")
        .cloned()
        .unwrap();
    assert_eq!(entry["status"], "ready", "{entry}");
    let source: Value =
        serde_json::from_slice(&fs::read(root.join("newemu/.source.json")).unwrap()).unwrap();
    assert_eq!(source["method"], "local");
    host.shutdown().await.unwrap();
}

/// Opens a [`SlowFetch`] when dropped: a test that fails while the install waits must not
/// leave its blocking download spinning, or dropping the runtime waits for it forever.
struct OpenOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A fetch whose downloads wait for `open` (a slow install).
struct SlowFetch {
    inner: DirFetch,
    open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    started: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl mygs_extension::install::Fetch for SlowFetch {
    fn bytes(&self, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        self.inner.bytes(url, limit)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> anyhow::Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        self.started.store(true, SeqCst);
        while !self.open.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.inner.file(url, dest, limit)
    }
}

/// While an install runs a local start is refused (not queued) and shutdown does not wait
/// for the install; nothing is left active.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_install_refuses_starts_and_does_not_delay_shutdown() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    };
    let f = fixture();
    put(&f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let gh = publish_extension(&f.base, "newemu", "0.1.0");
    let (open, started) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let _release = OpenOnDrop(open.clone());
    let installer = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(SlowFetch {
            inner: DirFetch(gh),
            open: open.clone(),
            started: started.clone(),
        }),
        api: "fixture://api".into(),
        raw: "fixture://raw".into(),
        download_prefix: "fixture://".into(),
        ..Default::default()
    };
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    let install = {
        let control = host.control();
        let mut request = json!({"type": "extensions.install", "url": "https://github.com/o/r", "confirm_runs_as_user": true});
        request["agreed"] = host.agree(&request).await;
        tokio::spawn(async move { wire::call(&control, &request).await })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.load(SeqCst) {
        assert!(
            Instant::now() < deadline,
            "the install never reached its download"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let start = Instant::now();
    let refused = host
        .op(json!({"type": "start-local-game", "game": rom_hash(b"local:doom")}))
        .await;
    assert_eq!(
        refused,
        json!({"ok": false, "message": "A game already owns this host.", "error": {"category": "conflict", "code": "host-busy", "message": "A game already owns this host."}})
    );
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the start waited for the install"
    );
    // A queued stop would shut down mid-install on the next drain tick.
    assert_eq!(
        host.op(json!({"type": "stop-after-game"})).await,
        json!({"ok": false, "error": "An extension change is in progress."})
    );
    let shutdown = Instant::now();
    host.shutdown().await.unwrap();
    assert!(
        shutdown.elapsed() < Duration::from_secs(10),
        "shutdown waited for the install"
    );
    // Let the abandoned install finish; the test process stands in for the host exiting.
    open.store(true, SeqCst);
    let _ = tokio::time::timeout(Duration::from_secs(10), install).await;
}

/// While an install runs, a paired device's runtime `starting` is refused with `host-busy`.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_install_refuses_a_remote_runtime_start() {
    if isolated_steam_client("a_running_install_refuses_a_remote_runtime_start") {
        return;
    }
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    };
    let f = fixture();
    let gh = publish_extension(&f.base, "newemu", "0.1.0");
    let (open, started) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let _release = OpenOnDrop(open.clone());
    let installer = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(SlowFetch {
            inner: DirFetch(gh),
            open: open.clone(),
            started: started.clone(),
        }),
        api: "fixture://api".into(),
        raw: "fixture://raw".into(),
        download_prefix: "fixture://".into(),
        ..Default::default()
    };
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    let portal_id = sha256_hex("steam:620");
    let game = launch_resolver::resolve_with_target(&host.api(), &phone(), &portal_id, None)
        .await
        .unwrap();
    let install = {
        let control = host.control();
        let mut request = json!({"type": "extensions.install", "url": "https://github.com/o/r", "confirm_runs_as_user": true});
        request["agreed"] = host.agree(&request).await;
        tokio::spawn(async move { wire::call(&control, &request).await })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.load(SeqCst) {
        assert!(
            Instant::now() < deadline,
            "the install never reached its download"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let integration = mygs_host::IntegrationConfig {
        api_socket: host.api(),
        management_socket: host.runtime.join("unused.sock"),
        local_game_lock: host.runtime.join("kytyps5/emulator.lock"),
    };
    let context = RuntimeContext::new(&integration, phone(), &game).unwrap();
    assert_eq!(
        context.prepare().await.unwrap_err().to_string(),
        "host-busy"
    );
    open.store(true, SeqCst);
    let _ = tokio::time::timeout(Duration::from_secs(10), install).await;
    host.shutdown().await.unwrap();
}

/// Removing an extension clears its secrets and leaves other extensions' secrets alone.
#[tokio::test(flavor = "multi_thread")]
async fn removing_an_extension_clears_its_secrets_on_the_host() {
    use mygs_extension::adapter::HostCalls;
    use mygs_host::host_daemon::extension_secrets::{ExtensionSecrets, MemorySecrets};
    let store = std::sync::Arc::new(MemorySecrets::default());
    let calls = ExtensionSecrets::new(store.clone());
    for ext in ["testemu", "otheremu"] {
        calls
            .call(ext, "secret.set", json!({"key": "token", "value": "t"}))
            .unwrap();
    }
    let mut host = sockets_up(start_with_secrets(
        fixture(),
        false,
        None,
        None,
        timing(),
        Default::default(),
        store.clone(),
    ))
    .await;
    let removed = host
        .op(json!({"type": "extensions.remove", "id": "testemu"}))
        .await;
    assert_eq!(removed["ok"], true, "{removed}");
    let get = |ext| {
        calls
            .call(ext, "secret.get", json!({"key": "token"}))
            .unwrap()
    };
    assert_eq!(get("testemu"), json!({"value": null}));
    assert_eq!(get("otheremu"), json!({"value": "t"}));
    host.shutdown().await.unwrap();
}

/// A removal that stops half way leaves an extension the library no longer lists, so nobody can
/// ask again: its secrets go all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_half_removed_extension_leaves_no_secrets() {
    use mygs_extension::adapter::HostCalls;
    use mygs_host::host_daemon::extension_secrets::{ExtensionSecrets, MemorySecrets};
    let store = std::sync::Arc::new(MemorySecrets::default());
    let calls = ExtensionSecrets::new(store.clone());
    calls
        .call(
            "testemu",
            "secret.set",
            json!({"key": "token", "value": "t"}),
        )
        .unwrap();
    let mut host = sockets_up(start_with_secrets(
        fixture(),
        false,
        None,
        None,
        timing(),
        Default::default(),
        store.clone(),
    ))
    .await;
    host.op(json!({"type": "extensions.list"})).await;
    // Its program is gone already and the rest cannot be deleted.
    let folder = host.f.base.join("extensions/testemu");
    empty_away(&folder.join("1.0.0"));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    let removed = host
        .op(json!({"type": "extensions.remove", "id": "testemu"}))
        .await;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(removed["ok"], false, "{removed}");
    assert_eq!(
        calls
            .call("testemu", "secret.get", json!({"key": "token"}))
            .unwrap(),
        json!({"value": null})
    );
    host.shutdown().await.unwrap();
}

/// An `agreed` as an app sends it, for a release that cannot be inspected.
fn some_agreed() -> Value {
    json!({"repository": "github.com/o/r", "tag": "v0.1.0", "commit": SHA, "method": "release",
        "prerelease": false, "file": {"name": "a", "sha256": "0".repeat(64)}, "launcher": null})
}

/// A removal that could not take anything away keeps the extension and its sign-in.
#[tokio::test(flavor = "multi_thread")]
async fn an_extension_that_could_not_be_removed_keeps_its_secrets() {
    use mygs_extension::adapter::HostCalls;
    use mygs_host::host_daemon::extension_secrets::{ExtensionSecrets, MemorySecrets};
    let store = std::sync::Arc::new(MemorySecrets::default());
    let calls = ExtensionSecrets::new(store.clone());
    calls
        .call(
            "testemu",
            "secret.set",
            json!({"key": "token", "value": "t"}),
        )
        .unwrap();
    let mut host = sockets_up(start_with_secrets(
        fixture(),
        false,
        None,
        None,
        timing(),
        Default::default(),
        store.clone(),
    ))
    .await;
    host.op(json!({"type": "extensions.list"})).await;
    // The folder cannot be read for now, which says nothing about what is in it.
    let folder = host.f.base.join("extensions/testemu");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
    let removed = host
        .op(json!({"type": "extensions.remove", "id": "testemu"}))
        .await;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(removed["ok"], false, "{removed}");
    assert_eq!(
        calls
            .call("testemu", "secret.get", json!({"key": "token"}))
            .unwrap(),
        json!({"value": "t"})
    );
    host.op(json!({"type": "reload-library", "wait": true}))
        .await;
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert!(list.to_string().contains("\"testemu\""), "{list}");
    host.shutdown().await.unwrap();
}

/// While a game owns the host, settings changes, installs and removals are refused.
#[tokio::test(flavor = "multi_thread")]
async fn extension_changes_are_refused_while_a_game_owns_the_host() {
    let mut host = started(false, None).await;
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let doom = rom_hash(b"local:doom");
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": doom}))
            .await["ok"],
        true
    );
    let busy = json!({"ok": false, "message": "A game already owns this host.", "error": {"category": "conflict", "code": "host-busy", "message": "A game already owns this host."}});
    let url = "https://github.com/o/r";
    assert_eq!(host.op(json!({"type": "extensions.install", "url": url, "agreed": some_agreed(), "confirm_runs_as_user": true})).await, busy);
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "testemu"}))
            .await,
        busy
    );
    // Reads still work, and the package is still there.
    assert_eq!(
        host.op(json!({"type": "extensions.list"})).await["extensions"][0]["id"],
        "testemu"
    );
    assert_eq!(host.op(json!({"type": "stop-game"})).await["ok"], true);
    host.shutdown().await.unwrap();
}

/// `shutdown` ends the host with exit 0 and the adapters it started are gone.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_stops_the_adapters() {
    let mut host = started(false, None).await;
    // Starts the adapter (it writes its pid into the data folder).
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let pid: i32 = fs::read_to_string(host.f.inputs.extensions.join("testemu/data/pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "the adapter runs");
    host.shutdown().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    // The pid is a zombie until its parent (the test process) reaps it, so check /proc.
    while fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z")) {
        assert!(Instant::now() < deadline, "the adapter outlived the host");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!host.control().exists() && !host.api().exists());
}

/// A host whose installer reads the fake GitHub of `testemu` under the fixture.
fn fixture_installer_config(gh: PathBuf) -> host_daemon::extensions::InstallerConfig {
    host_daemon::extensions::InstallerConfig {
        fetch: std::sync::Arc::new(DirFetch(gh)),
        api: "fixture://api".into(),
        raw: "fixture://raw".into(),
        download_prefix: "fixture://".into(),
        ..Default::default()
    }
}

fn hex16(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 16
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The extension list carries source, version, update and icon keys; icons come from the
/// install folder through the control op and the paired route; an icon that is missing, outside
/// the folder, a link or too large is just absent.
#[tokio::test(flavor = "multi_thread")]
async fn extension_list_icons_and_source() {
    let f = fixture();
    let install = f.inputs.extensions.join("testemu/1.0.0");
    fs::write(
        install.join("big.svg"),
        format!("<svg>{}</svg>", " ".repeat(300 * 1024)),
    )
    .unwrap();
    fs::write(
        install.join("icons/video.svg"),
        b"<svg><title>video</title></svg>",
    )
    .unwrap();
    std::os::unix::fs::symlink(install.join("icons/video.svg"), install.join("link.svg")).unwrap();
    // Extension page sections with icons; an item that is not a button has none.
    let section = |id: &str, icon: &str| {
        json!({"id": id, "surface": "panel", "title": id, "icon": icon, "items": [
            {"id": format!("{id}.on"), "kind": "switch", "label": "On", "scope": "device",
             "icon": "icons/video.svg"}]})
    };
    fs::write(
        f.data.join("page.json"),
        json!({"sections": [
            section("video", "icons/video.svg"),
            section("missing", "icons/nope.svg"),
            section("escape", "../x.svg"),
            section("huge", "big.svg"),
            section("linked", "link.svg"),
            section("wrongkind", "i.png"),
        ]})
        .to_string(),
    )
    .unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let list = host.op(json!({"type": "extensions.list"})).await;
    let ext = &list["extensions"][0];
    assert_eq!(ext["source_url"], "https://github.com/o/r");
    assert_eq!(
        (&ext["license"], &ext["method"]),
        (&json!("MIT"), &json!("release"))
    );
    assert_eq!(
        (
            &ext["version"],
            &ext["previous_version"],
            &ext["disabled"],
            &ext["status"]
        ),
        (
            &json!("1.0.0"),
            &Value::Null,
            &json!(false),
            &json!("ready")
        )
    );
    assert_eq!(
        ext["update"],
        json!({"available": false, "version": null, "tag": null, "channel": null, "prerelease": false, "agreed": null, "checked_at": null, "skipped": null})
    );
    let icons = ext["icons"].as_object().unwrap();
    let mut keys: Vec<&str> = icons.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["video"], "{icons:?}");
    assert!(icons.values().all(hex16));
    assert!(!ext.to_string().contains("icons/"), "{ext}");
    // The fixture's badge is not an SVG: no key.
    assert!(ext["badge"].is_null(), "{ext}");

    let key = icons["video"].as_str().unwrap().to_owned();
    let got = host
        .op(json!({"type": "extensions.icon", "id": "testemu", "key": key}))
        .await;
    assert_eq!(
        (&got["ok"], &got["content_type"], &got["data"]),
        (
            &json!(true),
            &json!("image/svg+xml"),
            &json!(mygs_host::host_library::base64(
                b"<svg><title>video</title></svg>"
            ))
        )
    );
    for bad in [
        json!({"type": "extensions.icon", "id": "testemu", "key": "0123456789abcdef"}),
        json!({"type": "extensions.icon", "id": "testemu", "key": "../x"}),
        json!({"type": "extensions.icon", "id": "nope", "key": key}),
    ] {
        assert_eq!(host.op(bad.clone()).await["ok"], false, "{bad}");
    }

    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/extensions"}))
        .await;
    let routed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(code, 200);
    for field in [
        "source_url",
        "license",
        "method",
        "version",
        "disabled",
        "icons",
        "update",
        "previous_version",
    ] {
        assert_eq!(routed["extensions"][0][field], ext[field], "{field}");
    }
    let path = format!("/mygs/v1/extensions/testemu/icon/{key}");
    let (code, header, body) = host.api_call(json!({"method": "GET", "path": path})).await;
    assert_eq!(
        (
            code,
            header["content_type"].clone(),
            header["etag"].clone(),
            body.as_slice()
        ),
        (
            200,
            json!("image/svg+xml"),
            json!(key),
            b"<svg><title>video</title></svg>".as_slice()
        )
    );
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": path, "if_none_match": key}))
        .await;
    assert_eq!((code, body.len()), (304, 0));
    assert_eq!(
        host.api_call(json!({"method": "POST", "path": path}))
            .await
            .0,
        405
    );
    assert_eq!(
        host.api_call(
            json!({"method": "GET", "path": "/mygs/v1/extensions/testemu/icon/0123456789abcdef"})
        )
        .await
        .0,
        404
    );
    assert_eq!(
        host.api_call(json!({"method": "GET", "path": "/mygs/v1/extensions/testemu/icon/xyz"}))
            .await
            .0,
        404
    );
    assert_eq!(
        host.api_call(
            json!({"method": "GET", "path": "/mygs/v1/extensions/nope/icon/".to_owned() + &key})
        )
        .await
        .0,
        404
    );
    // A changed icon is a new key; the old key stops resolving.
    fs::write(
        install.join("icons/video.svg"),
        b"<svg><title>changed</title></svg>",
    )
    .unwrap();
    assert_eq!(
        host.api_call(json!({"method": "GET", "path": path}))
            .await
            .0,
        404
    );
    host.shutdown().await.unwrap();
}

/// The manifest's `[assets] badge` is served by key like the icons: on the extension in
/// `extensions.list`, on each of its games in `/mygs/v1/library` (`extension_badge`), through
/// `extensions.icon` and the paired icon route. Its path never leaves the host; an unusable badge
/// is just absent.
#[tokio::test(flavor = "multi_thread")]
async fn extension_badge_is_served_by_key() {
    const BADGE: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"1\"/></svg>";
    let f = fixture();
    fs::write(f.inputs.extensions.join("testemu/1.0.0/b.svg"), BADGE).unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let key = rom_hash(BADGE)[..16].to_owned();
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(list["extensions"][0]["badge"], key);
    assert!(!list.to_string().contains("b.svg"), "{list}");
    let got = host
        .op(json!({"type": "extensions.icon", "id": "testemu", "key": key}))
        .await;
    assert_eq!(
        (&got["ok"], &got["content_type"], &got["data"]),
        (
            &json!(true),
            &json!("image/svg+xml"),
            &json!(mygs_host::host_library::base64(BADGE))
        )
    );
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    assert_eq!(code, 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    assert!(!library.to_string().contains("b.svg"));
    let games = library["games"].as_array().unwrap();
    for game in games {
        let expected = if game["extension"] == "testemu" {
            json!(key)
        } else {
            Value::Null
        };
        assert_eq!(game["extension_badge"], expected, "{game}");
    }
    assert!(games.iter().any(|g| g["extension"] == "testemu"));
    let (code, header, body) = host
        .api_call(
            json!({"method": "GET", "path": format!("/mygs/v1/extensions/testemu/icon/{key}")}),
        )
        .await;
    assert_eq!(
        (code, header["content_type"].clone(), body.as_slice()),
        (200, json!("image/svg+xml"), BADGE)
    );
    host.shutdown().await.unwrap();
}

/// A launch variant reaches `launch.plan`; unknown and non-variant ids are refused before it.
#[tokio::test(flavor = "multi_thread")]
async fn launch_variants_resolve_through_launch_plan() {
    let fixture = fixture();
    fs::write(fixture.data.join("page.json"), json!({
        "remove": ["test.variants"],
        "sections": [{"id":"test.variants", "surface":"menu", "items":[
            {"id":"launch.cheats", "kind":"button", "label":"Launch with cheats", "launch":true, "remote":true},
            {"id":"launch.owner", "kind":"button", "label":"Owner launch", "launch":true}
        ]}]
    }).to_string()).unwrap();
    let mut host = sockets_up(start_on(fixture, false, None, None)).await;
    let game = ext_id("a");
    let plan = host.f.data.join("last-plan-params.json");
    let resolved = launch_resolver::resolve_planned(
        &host.api(),
        &phone(),
        &game,
        None,
        None,
        Some("launch.cheats"),
    )
    .await
    .unwrap()
    .0;
    assert!(
        resolved
            .args
            .windows(2)
            .any(|w| w == ["--variant", "launch.cheats"]),
        "{:?}",
        resolved.args
    );
    let params: Value = serde_json::from_slice(&fs::read(&plan).unwrap()).unwrap();
    assert_eq!(params["variant"], "launch.cheats");
    assert!(params.get("action").is_none());
    let plain = launch_resolver::resolve_planned(&host.api(), &phone(), &game, None, None, None)
        .await
        .unwrap()
        .0;
    assert!(!plain.args.contains(&"--variant".to_owned()));
    assert!(
        serde_json::from_slice::<Value>(&fs::read(&plan).unwrap())
            .unwrap()
            .get("variant")
            .is_none()
    );

    let call = |body: Value| json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": body, "client": {"id": PHONE, "name": "Phone"}});
    fs::remove_file(&plan).unwrap();
    let (status, _, body) = host
        .api_call(call(
            json!({"game": game, "runtime_runner_id": "installed-fixture"}),
        ))
        .await;
    assert_eq!(status, 403);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        "owner-local-runtime-required"
    );
    for action in [
        "cloud-local",
        "cloud-retry",
        "cloud-use-local",
        "cloud-use-remote",
        "standalone",
        "standalone-cloud-retry",
    ] {
        // This game's source has no such action, so the id is refused as unknown. "Play with
        // MyGS" stays the owner's.
        let (code, _, body) = host
            .api_call(call(json!({"game":game,"launch_action":action})))
            .await;
        assert_eq!(
            (code, serde_json::from_slice::<Value>(&body).unwrap()),
            if action.starts_with("standalone") {
                (403, json!({"error": "owner-only"}))
            } else {
                (400, json!({"error": "invalid-launch-action"}))
            },
            "{action}"
        );
        // Access switches an older host stored change nothing.
        let old = json!({"method": "POST", "path": "/mygs/internal/resolve-launch",
            "body": {"game": game, "launch_action": action},
            "client": {"id": PHONE, "name": "Phone",
                "access": {"enabled": false, "launch": false, "controllers_only": true}}});
        let (old_code, _, old_body) = host.api_call(old).await;
        assert_eq!((old_code, old_body), (code, body), "{action}");
    }
    for (action, status, code) in [
        (json!("cheats"), 400, "invalid-launch-action"),
        (json!("cheats.fetch"), 400, "invalid-launch-action"),
        (json!("nope"), 400, "invalid-launch-action"),
        (json!("launch.owner"), 403, "owner-only"),
        (json!(""), 400, "bad-body"),
        (json!(7), 400, "bad-body"),
    ] {
        let (got, _, body) = host
            .api_call(call(json!({"game": game, "launch_action": action})))
            .await;
        assert_eq!(
            (got, serde_json::from_slice::<Value>(&body).unwrap()),
            (status, json!({"error": code})),
            "{action}"
        );
    }
    for id in [sha256_hex("steam:620"), rom_hash(b"local:doom")] {
        assert_eq!(
            host.api_call(call(json!({"game": id, "launch_action": "launch.cheats"})))
                .await
                .0,
            404,
            "{id}"
        );
    }
    assert!(
        !plan.exists(),
        "launch.plan was never asked for a refused action"
    );

    let local =
        |action: Value| json!({"type": "start-local-game", "game": game, "launch_action": action});
    for action in ["nope", "cheats"] {
        let refused = host.op(local(json!(action))).await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(
            refused["error"]["code"], "invalid-launch-action",
            "{refused}"
        );
        assert_eq!(refused["message"], "Unknown launch action.", "{refused}");
    }
    assert_eq!(
        host.op(local(json!(7))).await,
        json!({"ok": false, "error": "Invalid local launch request."})
    );
    assert!(!plan.exists());
    host.shutdown().await.unwrap();
}

/// Disable keeps the games out of the library, stops and does not start the adapter, refuses
/// launches, keeps settings usable, and survives a host restart.
#[tokio::test(flavor = "multi_thread")]
async fn disabling_an_extension() {
    let mut host = started(false, None).await;
    let game = ext_id("a");
    let library = |host: &Host| {
        let api = host.api();
        async move {
            let (header, body) =
                wire::call(&api, &json!({"method": "GET", "path": "/mygs/v1/library"}))
                    .await
                    .unwrap();
            assert_eq!(header["status"], 200);
            serde_json::from_slice::<Value>(&body).unwrap()["games"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    assert!(library(&host).await.contains(&game));
    let pid_file = host.f.data.join("pid");
    let pid = || -> i32 {
        fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };

    let off = host
        .op(json!({"type": "extensions.set_enabled", "id": "testemu", "enabled": false}))
        .await;
    assert_eq!(off, json!({"ok": true}));
    // Read after the disable: with no idle time each reload starts a new adapter, so one read
    // earlier may name an adapter a startup reload already replaced.
    let first = pid();
    assert!(host.f.inputs.extensions.join("testemu/.disabled").exists());
    let ids = library(&host).await;
    assert!(
        ids.iter().all(|id| *id != game && *id != PS5),
        "no game of the disabled extension: {ids:?}"
    );
    assert!(ids.contains(&sha256_hex("steam:620")), "other sources stay");
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(
        (
            &list["extensions"][0]["disabled"],
            &list["extensions"][0]["status"]
        ),
        (&json!(true), &json!("ready"))
    );
    let gone = |pid: i32| {
        fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |s| s.contains(") Z"))
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !gone(first) {
        assert!(
            Instant::now() < deadline,
            "the adapter of a disabled extension keeps running"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    host.op(json!({"type": "reload-library"})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(pid(), first, "no new adapter");

    let call = json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": game}, "client": {"id": PHONE, "name": "Phone"}});
    let (code, _, body) = host.api_call(call).await;
    assert_eq!(
        (code, serde_json::from_slice::<Value>(&body).unwrap()),
        (409, json!({"error": "extension-disabled"}))
    );
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": game}))
            .await,
        json!({"ok": false, "error": "extension-disabled"})
    );
    host.shutdown().await.unwrap();
    let Host { f, .. } = host;
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(list["extensions"][0]["disabled"], true);
    assert!(!library(&host).await.contains(&game));
    // Remembered across the restart.
    let call = json!({"method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": game}, "client": {"id": PHONE, "name": "Phone"}});
    assert_eq!(host.api_call(call).await.0, 409);
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": game}))
            .await,
        json!({"ok": false, "error": "extension-disabled"})
    );

    assert_eq!(
        host.op(json!({"type": "extensions.set_enabled", "id": "testemu", "enabled": true}))
            .await,
        json!({"ok": true})
    );
    assert!(!host.f.inputs.extensions.join("testemu/.disabled").exists());
    assert!(library(&host).await.contains(&game));
    assert_eq!(
        host.op(json!({"type": "extensions.list"})).await["extensions"][0]["disabled"],
        false
    );
    let fail = |e: &str| json!({"ok": false, "error": e});
    assert_eq!(
        host.op(json!({"type": "extensions.set_enabled", "id": "testemu"}))
            .await,
        fail("Invalid request.")
    );
    assert_eq!(
        host.op(json!({"type": "extensions.set_enabled", "id": "../x", "enabled": false}))
            .await,
        fail("Unknown emulator.")
    );
    assert_eq!(
        host.op(json!({"type": "extensions.set_enabled", "id": "nope", "enabled": false}))
            .await["ok"],
        false
    );
    host.shutdown().await.unwrap();
}

/// Update check, update, rollback and delete-data against the fake GitHub; no network.
#[tokio::test(flavor = "multi_thread")]
async fn extension_update_rollback_and_delete_data() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let root = host.f.inputs.extensions.join("testemu");
    let fail = |e: &str| json!({"ok": false, "error": e});
    let source: Value =
        serde_json::from_slice(&fs::read(root.join(".source.json")).unwrap()).unwrap();
    assert_eq!(
        (
            &source["url"],
            &source["owner"],
            &source["repo"],
            &source["commit"],
            &source["method"],
            &source["version"]
        ),
        (
            &json!("https://github.com/o/r"),
            &json!("o"),
            &json!("r"),
            &json!(SHA),
            &json!("release"),
            &json!("1.0.0")
        )
    );
    assert_eq!(
        root.join(".source.json")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        host.op(json!({"type": "extensions.rollback", "id": "testemu"}))
            .await,
        fail("There is no previous version.")
    );

    let checked = host.op(json!({"type": "extensions.check_updates"})).await;
    assert_eq!(
        (
            &checked["ok"],
            &checked["updates"]["testemu"]["available"],
            &checked["updates"]["testemu"]["version"]
        ),
        (&json!(true), &json!(false), &json!("1.0.0")),
        "{checked}"
    );
    assert!(
        checked["updates"]["testemu"]["checked_at"]
            .as_str()
            .is_some_and(|t| t.len() == 20 && t.ends_with('Z')),
        "{checked}"
    );
    publish_extension(&host.f.base, "testemu", "1.1.0");
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let checked = host
        .op(json!({"type": "extensions.check_updates", "id": "testemu"}))
        .await;
    assert_eq!(
        (
            &checked["updates"]["testemu"]["available"],
            &checked["updates"]["testemu"]["version"]
        ),
        (&json!(true), &json!("1.1.0")),
        "{checked}"
    );
    assert!(root.join(".update.json").exists() && !root.join("1.1.0").exists());
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(
        (
            &list["extensions"][0]["version"],
            &list["extensions"][0]["update"]["available"],
            &list["extensions"][0]["update"]["version"]
        ),
        (&json!("1.0.0"), &json!(true), &json!("1.1.0"))
    );
    assert_eq!(
        host.op(json!({"type": "extensions.check_updates", "id": "nope"}))
            .await,
        fail("The emulator is not installed.")
    );
    assert_eq!(
        host.op(json!({"type": "extensions.check_updates", "id": "../x"}))
            .await,
        fail("Unknown emulator.")
    );

    let url = "https://github.com/o/r";
    let inspected = host
        .op(json!({"type": "extensions.inspect", "url": url}))
        .await;
    assert_eq!(
        (
            &inspected["summary"]["version"],
            &inspected["summary"]["installed_version"]
        ),
        (&json!("1.1.0"), &json!("1.0.0")),
        "{inspected}"
    );
    let installed = host.agreed_op(json!({"type": "extensions.install", "url": url, "commit": SHA, "confirm_runs_as_user": true})).await;
    assert_eq!(
        installed,
        json!({"ok": true, "id": "testemu", "version": "1.1.0"})
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    let ext = &list["extensions"][0];
    assert_eq!(
        (
            &ext["version"],
            &ext["previous_version"],
            &ext["update"]["available"],
            &ext["status"]
        ),
        (
            &json!("1.1.0"),
            &json!("1.0.0"),
            &json!(false),
            &json!("ready")
        ),
        "{ext}"
    );
    // The cached check described the old version: it is worked out again from the cached
    // release list (nothing newer), and its time stays.
    let kept: Value =
        serde_json::from_slice(&fs::read(root.join(".update.json")).unwrap()).unwrap();
    assert_eq!(
        (&kept["available"], &kept["version"]),
        (&json!(false), &json!("1.1.0")),
        "{kept}"
    );
    assert!(kept["checked_at"].is_string(), "{kept}");

    assert_eq!(
        host.op(json!({"type": "extensions.rollback", "id": "testemu"}))
            .await,
        json!({"ok": true, "id": "testemu", "version": "1.0.0"})
    );
    // The source record describes the version now in use (its own record, written at install).
    let source: Value =
        serde_json::from_slice(&fs::read(root.join(".source.json")).unwrap()).unwrap();
    assert_eq!(
        (
            &source["url"],
            &source["version"],
            &source["commit"],
            &source["method"]
        ),
        (
            &json!("https://github.com/o/r"),
            &json!("1.0.0"),
            &json!(SHA),
            &json!("release")
        )
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(
        (
            &list["extensions"][0]["version"],
            &list["extensions"][0]["previous_version"]
        ),
        (&json!("1.0.0"), &json!("1.1.0"))
    );
    assert_eq!(
        host.op(json!({"type": "extensions.rollback", "id": "testemu"}))
            .await["version"],
        "1.1.0"
    );
    let source: Value =
        serde_json::from_slice(&fs::read(root.join(".source.json")).unwrap()).unwrap();
    assert_eq!(
        (&source["version"], &source["commit"], &source["method"]),
        (&json!("1.1.0"), &json!(SHA), &json!("release"))
    );

    // Losing the legacy record leaves the active release's provenance intact.
    fs::remove_file(root.join(".source.json")).unwrap();
    let still_known = host.op(json!({"type": "extensions.check_updates"})).await;
    assert_eq!(still_known["updates"]["testemu"]["version"], "1.1.0");
    assert_eq!(still_known["updates"]["testemu"]["available"], false);

    // A release with neither record has no source to check.
    fs::remove_file(root.join("1.1.0/.source.json")).unwrap();
    host.op(json!({"type": "reload-library"})).await;
    let skipped = host.op(json!({"type": "extensions.check_updates"})).await;
    assert_eq!(skipped["updates"]["testemu"], Value::Null, "{skipped}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        host.op(json!({"type": "extensions.list"})).await["extensions"][0]["source_url"],
        Value::Null
    );
    fs::write(root.join(".source.json"), json!({"url": url, "owner": "o", "repo": "r", "commit": SHA, "method": "release", "version": "1.1.0"}).to_string()).unwrap();
    fs::remove_dir_all(host.f.base.join("fx-testemu/gh/api")).unwrap();
    let broken = host.op(json!({"type": "extensions.check_updates"})).await;
    assert_eq!(broken["ok"], true);
    assert!(
        broken["updates"]["testemu"]["error"].is_string(),
        "{broken}"
    );
    assert_eq!(
        host.op(json!({"type": "extensions.check_updates", "id": "testemu"}))
            .await["ok"],
        false
    );
    let all = host
        .op(json!({"type": "extensions.check_updates", "id": null}))
        .await;
    assert_eq!(
        all["ok"], true,
        "a null id checks all and reports per emulator: {all}"
    );
    assert!(all["updates"]["testemu"]["error"].is_string(), "{all}");

    fs::write(root.join("data/save.bin"), b"keep").unwrap();
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "testemu", "delete_data": "yes"}))
            .await,
        fail("Invalid request.")
    );
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "testemu", "delete_data": false}))
            .await,
        json!({"ok": true})
    );
    assert_eq!(fs::read(root.join("data/save.bin")).unwrap(), b"keep");
    assert!(!root.join(".source.json").exists() && !root.join(".disabled").exists());
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "testemu", "delete_data": true}))
            .await,
        json!({"ok": true})
    );
    assert!(!root.exists(), "the whole folder is gone");
    host.shutdown().await.unwrap();
}

/// Rollback, disable and remove are install changes: refused while a game owns the host.
/// Update checks make no request then either.
#[tokio::test(flavor = "multi_thread")]
async fn new_extension_changes_are_refused_while_a_game_owns_the_host() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": rom_hash(b"local:doom")}))
            .await["ok"],
        true
    );
    let busy = json!({"ok": false, "message": "A game already owns this host.", "error": {"category": "conflict", "code": "host-busy", "message": "A game already owns this host."}});
    assert_eq!(
        host.op(json!({"type": "extensions.rollback", "id": "testemu"}))
            .await,
        busy
    );
    assert_eq!(
        host.op(json!({"type": "extensions.set_enabled", "id": "testemu", "enabled": false}))
            .await,
        busy
    );
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "testemu", "delete_data": true}))
            .await,
        busy
    );
    // No request to GitHub during a game: checks are refused with a plain message.
    let refused = json!({"ok": false, "error": "Updates are not checked while a game is running."});
    assert_eq!(
        host.op(json!({"type": "extensions.check_updates"})).await,
        refused
    );
    assert_eq!(
        host.op(json!({"type": "extensions.releases", "id": "testemu", "refresh": true}))
            .await,
        refused
    );
    // A channel change is saved and answered from the stored list.
    assert_eq!(
        host.op(json!({"type": "extensions.set_channel", "id": "testemu", "channel": "stable"}))
            .await["channel"],
        "stable"
    );
    assert_eq!(
        host.op(json!({"type": "extensions.list"})).await["ok"],
        true
    );
    assert!(host.f.inputs.extensions.join("testemu/data").exists());
    assert_eq!(host.op(json!({"type": "stop-game"})).await["ok"], true);
    host.shutdown().await.unwrap();
}

/// Library entries of an extension carry `extension`; Steam and local ones do not.
#[tokio::test(flavor = "multi_thread")]
async fn games_name_their_extension() {
    let mut host = started(false, None).await;
    let api = host.api();
    let (header, body) = wire::call(&api, &json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await
        .unwrap();
    assert_eq!(header["status"], 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    let games = library["games"].as_array().unwrap();
    let steam = sha256_hex("steam:620");
    let local = rom_hash(b"local:doom");
    for g in games {
        if matches!(g["source"].as_str(), Some("steam" | "local")) {
            assert!(g.get("extension").is_none(), "{g}");
        } else {
            assert_eq!(g["extension"], "testemu", "{g}");
        }
    }
    assert!(
        games.iter().any(|g| g["id"] == steam)
            && games.iter().any(|g| g["id"] == local)
            && games.iter().any(|g| g["extension"] == "testemu")
    );

    host.shutdown().await.unwrap();
}

/// Repair reinstalls the installed version in place; another version, or the one `.previous`
/// names, is refused.
#[tokio::test(flavor = "multi_thread")]
async fn extension_repair_reinstalls_the_current_version() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let root = host.f.inputs.extensions.join("testemu");
    let url = "https://github.com/o/r";
    publish_extension(&host.f.base, "testemu", "1.1.0");
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let go = |extra: Value| {
        let mut r = json!({"type": "extensions.install", "url": url, "commit": SHA, "confirm_runs_as_user": true});
        r.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        r
    };
    assert_eq!(host.agreed_op(go(json!({}))).await["version"], "1.1.0");
    assert_eq!(
        fs::read_to_string(root.join(".previous")).unwrap().trim(),
        "1.0.0"
    );

    // A plain install of the same version is refused; repair is a separate request.
    assert_eq!(host.agreed_op(go(json!({}))).await["ok"], false);
    assert_eq!(
        host.agreed_op(go(json!({"repair": "yes"}))).await,
        json!({"ok": false, "error": "Invalid request."})
    );
    fs::remove_file(root.join("1.1.0/icons/video.svg")).unwrap();
    fs::write(root.join("1.1.0/junk.txt"), "x").unwrap();
    fs::remove_file(root.join(".source.json")).unwrap();
    let pid_file = host.f.data.join("pid");
    let before: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        host.agreed_op(go(json!({"repair": true}))).await,
        json!({"ok": true, "id": "testemu", "version": "1.1.0"})
    );
    assert!(root.join("1.1.0/icons/video.svg").is_file() && !root.join("1.1.0/junk.txt").exists());
    // The adapter that ran the replaced files is stopped; the next call starts the new ones.
    let after: i32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_ne!(before, after, "a repair restarts the adapter");
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(format!("/proc/{before}/stat")).is_ok_and(|s| !s.contains(") Z")) {
        assert!(
            Instant::now() < deadline,
            "the pre-repair adapter keeps running"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        fs::read_to_string(root.join(".previous")).unwrap().trim(),
        "1.0.0"
    );
    assert_eq!(
        fs::read_to_string(root.join(".current")).unwrap().trim(),
        "1.1.0"
    );
    let source: Value =
        serde_json::from_slice(&fs::read(root.join(".source.json")).unwrap()).unwrap();
    assert_eq!(
        (&source["version"], &source["commit"]),
        (&json!("1.1.0"), &json!(SHA))
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(
        (
            &list["extensions"][0]["version"],
            &list["extensions"][0]["previous_version"],
            &list["extensions"][0]["status"]
        ),
        (&json!("1.1.0"), &json!("1.0.0"), &json!("ready"))
    );

    // A repair never installs the version `.previous` names; an install of it does.
    publish_extension(&host.f.base, "testemu", "1.0.0");
    fs::write(host.f.data.join("version"), "1.0.0").unwrap();
    let current = || fs::read_to_string(root.join(".current")).unwrap();
    let repaired = host.agreed_op(go(json!({"repair": true}))).await;
    assert_eq!(repaired["ok"], false, "{repaired}");
    assert_eq!(current().trim(), "1.1.0");
    let installed = host.agreed_op(go(json!({}))).await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(current().trim(), "1.0.0");
    host.shutdown().await.unwrap();
}

/// Disabling twice, or before the library first loaded, never forgets the remembered games;
/// settings calls on a disabled emulator can overlap without failing.
#[tokio::test(flavor = "multi_thread")]
async fn disable_keeps_the_remembered_games() {
    let mut host = started(false, None).await;
    let marker = host.f.inputs.extensions.join("testemu/.disabled");
    let off = json!({"type": "extensions.set_enabled", "id": "testemu", "enabled": false});
    // The very first call: the library is not loaded yet.
    assert_eq!(host.op(off.clone()).await, json!({"ok": true}));
    let first: Vec<String> = serde_json::from_str(&fs::read_to_string(&marker).unwrap()).unwrap();
    assert!(first.len() >= 2, "the games were remembered: {first:?}");
    assert_eq!(host.op(off.clone()).await, json!({"ok": true}));
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&fs::read_to_string(&marker).unwrap()).unwrap(),
        first,
        "a second disable keeps them"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_host_stop_preserves_game_blocks_launch_and_can_be_cancelled() {
    let mut host = started(true, None).await;
    host.wait_state("Ready", Duration::from_secs(60)).await;
    fs::write(host.profile.join("stub-running"), PS5).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if host.op(json!({"type":"status"})).await["stream_game_running"] == true {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        host.op(json!({"type":"stop-after-game"})).await,
        json!({"ok":true,"stop_after_game":true})
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let status = host.op(json!({"type":"status"})).await;
    assert_eq!(status["stop_after_game"], true);
    assert_eq!(status["stream_game_running"], true);
    assert!(
        !host
            .events()
            .iter()
            .any(|e| e == "close" || e == "shutdown"),
        "Keep must never close a game"
    );
    let (code, _, _) = host.api_call(json!({"method":"POST","path":"/mygs/internal/resolve-launch", "client":{"id":PHONE,"name":"Phone"},"body":{"game":PS5}})).await;
    assert_eq!(code, 409, "draining host must refuse new launches");
    assert_eq!(
        host.op(json!({"type":"cancel-stop-after-game"})).await["ok"],
        true
    );
    assert_eq!(
        host.op(json!({"type":"status"})).await["stop_after_game"],
        false
    );
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !host.task.as_ref().unwrap().is_finished(),
        "cancel must leave hosting running"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_host_stop_finishes_only_after_current_game_ends() {
    let mut host = started(true, None).await;
    host.wait_state("Ready", Duration::from_secs(10)).await;
    fs::write(host.profile.join("stub-running"), PS5).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while host.op(json!({"type":"status"})).await["stream_game_running"] != true {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(host.op(json!({"type":"stop-after-game"})).await["ok"], true);
    assert!(!host.task.as_ref().unwrap().is_finished());
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    tokio::time::timeout(Duration::from_secs(10), host.task.take().unwrap())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(host.events().iter().any(|e| e == "shutdown"));
    assert!(!host.events().iter().any(|e| e == "close"));
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_host_stop_keeps_local_game_alive_until_natural_exit() {
    let mut host = started(false, None).await;
    // A bounded fake game records natural completion. SIGTERM would skip this marker.
    put(
        &host.f.base,
        "doom/doom",
        b"#!/bin/sh\nsleep 2\nprintf ended > natural-exit\n",
    );
    let doom = rom_hash(b"local:doom");
    assert_eq!(
        host.op(json!({"type":"start-local-game","game":doom}))
            .await["ok"],
        true
    );
    assert_eq!(host.op(json!({"type":"stop-after-game"})).await["ok"], true);
    let status = host.op(json!({"type":"status"})).await;
    assert_eq!(status["local_game_running"], true);
    assert_eq!(status["stop_after_game"], true);
    assert_eq!(
        host.op(json!({"type":"start-local-game","game":doom}))
            .await["ok"],
        false
    );
    tokio::time::timeout(Duration::from_secs(15), host.task.take().unwrap())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        fs::read_to_string(host.f.base.join("doom/natural-exit")).unwrap(),
        "ended"
    );
}

/// No game is run: this owned fixture exercises the new preparation/admission handshake.
#[test]
fn stub_preparing() {
    let Ok(arguments) = std::env::var("MYGS_PREPARATION_STUB") else {
        return;
    };
    let arguments: Vec<String> = serde_json::from_str(&arguments).unwrap();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let client=TrustedClient{id:arguments[4].clone(),name:"Fixture".into(),paired_at:None,last_seen: None, console: false, kind: None, method: None, approved_by: None};
        let (game,_)=launch_resolver::resolve_local_planned(Path::new(&arguments[2]),&client,&arguments[5],None,None).await.unwrap();
        let integration=mygs_host::IntegrationConfig{api_socket:arguments[2].clone().into(),local_game_lock:arguments[3].clone().into(),management_socket:arguments[2].clone().into()};
        let context=RuntimeContext::new(&integration,client,&game).unwrap();
        let mut wire=serde_json::to_value(context).unwrap();
        let owner:u32=arguments[6].parse().unwrap();
        wire["owner_pid"]=json!(owner);wire["owner_start"]=json!(launch_resolver::process_start(owner).unwrap());
        let context:RuntimeContext=serde_json::from_value(wire).unwrap();
        context.prepare().await.unwrap();
        let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        let prepared=tokio::select! {
            result=context.prepare_operation(async{tokio::time::sleep(Duration::from_secs(1)).await;Ok(())})=>result.is_ok(),
            _=term.recv()=>false,
        };
        let mut held=None;
        if prepared {
            context.notify("claim").await.unwrap();
            let lock=fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&integration.local_game_lock).unwrap();
            lock.set_permissions(fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(unsafe{libc::flock(lock.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)},0);
            held=Some(lock);
            context.notify("acquired").await.unwrap();
            context.notify("spawned").await.unwrap();
            tokio::select!{_=term.recv()=>{},_=tokio::time::sleep(Duration::from_secs(8))=>{}}
        }
        drop(held);
        context.clear().await.unwrap();
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn local_preparation_returns_early_then_starts_and_cancels_only_its_owned_generation() {
    let mut short = timing();
    // Long enough for a loaded machine to start the stub; early return is proven by the
    // "preparing" phase while nothing has spawned, not by a wall-clock bound.
    short.local_deadline = Duration::from_secs(10);
    let mut host = sockets_up(start_timed(fixture(), false, None, None, short)).await;
    // Dispatch only local-launch to the isolated helper; all other commands remain real.
    let script = format!(
        r#"#!/usr/bin/python3
import os,sys,json
if sys.argv[1]=='local-launch':
    os.environ['MYGS_PREPARATION_STUB']=json.dumps(sys.argv[1:])
    os.execv({test:?},[{test:?},'--exact','stub_preparing','--nocapture','--test-threads=1'])
os.execv({backend:?},[{backend:?}]+sys.argv[1:])
"#,
        test = std::env::current_exe().unwrap().to_string_lossy(),
        backend = mygs_host_binary().display()
    );
    fs::write(host.f.base.join("backend"), script).unwrap();
    let game = sha256_hex("local:doom");
    let response = host
        .op(json!({"type":"start-local-game","game":game,"preparation_progress":true}))
        .await;
    assert_eq!(response["phase"], "preparing", "{response}");
    let generation = response["generation"].as_u64().unwrap();
    let status = host.op(json!({"type":"status"})).await;
    assert_eq!(status["local_game_preparing"], true);
    assert_eq!(status["local_game_spawned"], false);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = host.op(json!({"type":"status"})).await;
        if status["local_game_spawned"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "{status}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        host.op(json!({"type":"cancel-local-preparation","game":game,"generation":generation}))
            .await["ok"],
        true
    );
    let next = host
        .op(json!({"type":"start-local-game","game":game,"preparation_progress":true}))
        .await;
    assert_eq!(next["phase"], "preparing");
    assert_eq!(
        host.op(json!({"type":"cancel-local-preparation","game":game,"generation":generation}))
            .await["ok"],
        false
    );
    assert_eq!(
        host.op(json!({"type":"status"})).await["local_game_preparing"],
        true
    );
    assert_eq!(
        host.op(
            json!({"type":"cancel-local-preparation","game":game,"generation":next["generation"]})
        )
        .await["ok"],
        true
    );
    let status = host.op(json!({"type":"status"})).await;
    assert_eq!(status["local_game_running"], false);
    assert_eq!(status["ownership_blocked"], false);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn launch_log_keeps_one_timeline_and_steam_refusal_routing() {
    if isolated_steam_client_checked(
        "launch_log_keeps_one_timeline_and_steam_refusal_routing",
        |output| {
            let field = |line: &str, key: &str| {
                line.split_whitespace()
                    .find_map(|part| part.strip_prefix(&format!("{key}=")))
                    .unwrap()
                    .to_owned()
            };
            let mut traces = std::collections::BTreeMap::<String, Vec<&str>>::new();
            for line in output
                .lines()
                .filter(|line| line.contains(" stage=") && line.contains(" launch="))
            {
                traces.entry(field(line, "launch")).or_default().push(line);
            }
            assert_eq!(traces.len(), 4, "{output}");
            let mut accepted = 0;
            let mut refused = 0;
            for lines in traces.values() {
                for stage in ["request", "resolve", "end"] {
                    assert!(
                        lines
                            .iter()
                            .any(|line| line.contains(&format!("stage={stage} "))),
                        "missing {stage}: {lines:?}"
                    );
                }
                let elapsed: Vec<u64> = lines
                    .iter()
                    .map(|line| field(line, "elapsed_ms").parse().unwrap())
                    .collect();
                assert!(
                    elapsed.windows(2).all(|pair| pair[0] <= pair[1]),
                    "{lines:?}"
                );
                let ends: Vec<_> = lines
                    .iter()
                    .filter(|line| line.contains("stage=end "))
                    .collect();
                assert_eq!(
                    ends.len(),
                    1,
                    "one terminal event even when the game fails after spawn: {lines:?}"
                );
                let end = ends[0];
                if end.contains("result=accepted") {
                    accepted += 1;
                    assert!(lines.iter().any(|line| line.contains("stage=spawn ")));
                } else {
                    refused += 1;
                    assert!(end.contains("result=refused"), "{end}");
                }
                if end.contains(&format!(
                    "game={}",
                    mygs_library::log::short_id(&sha256_hex("steam:620"))
                )) {
                    let resolve = lines
                        .iter()
                        .rev()
                        .find(|line| line.contains("stage=resolve "))
                        .expect("Steam launch must log its routing decision");
                    // /proc is shared with the machine: a busy Steam app of the same user is
                    // seen and refuses the standalone choice before the session check.
                    let kind = if end.contains("official=Running official_idle=false") {
                        "kind=steam-close-required"
                    } else {
                        "kind=steam-signin-required"
                    };
                    for item in [
                        kind,
                        "route_facts choice=Some(Standalone)",
                        "evidence=Unknown",
                        "session=Missing",
                        "official=",
                        "steam_tool=NotWindows",
                    ] {
                        assert!(end.contains(item), "missing {item}: {end}");
                        assert!(resolve.contains(item), "missing {item}: {resolve}");
                    }
                }
            }
            assert_eq!((accepted, refused), (2, 2));
        },
    ) {
        return;
    }
    let mut host = started(false, None).await;
    // These fixtures are bounded shell processes, never installed games.
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nexec sleep 10\n");
    let doom = sha256_hex("local:doom");
    let reply = host
        .op(json!({"type":"start-local-game", "game":doom}))
        .await;
    let stop = host.op(json!({"type":"stop-game"})).await;
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(stop["ok"], true, "{stop}");
    // A missing compositor fails preparation after the recipe was resolved.
    fs::create_dir_all(host.native()).unwrap();
    fs::write(host.f.base.join("local-display"), b"").unwrap();
    let config = mygs_host::HostConfig {
        compositor_binary: host.f.base.join("missing-compositor"),
        ..Default::default()
    };
    let config_path = host.native().join("host.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600)).unwrap();
    let reply = host.op(json!({"type":"start-local-game", "game":doom, "stream_target":{"width":1920,"height":1080,"fps":60}})).await;
    assert_eq!(reply["ok"], false, "{reply}");
    // The game in its own window again: every local start now plays in the compositor.
    fs::remove_file(host.f.base.join("local-display")).unwrap();
    // A game crash after admission must not change the launch's accepted end.
    put(&host.f.base, "doom/doom", b"#!/bin/sh\nsleep 0.3\nexit 7\n");
    let reply = host
        .op(json!({"type":"start-local-game", "game":doom}))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = host.op(json!({"type":"status"})).await;
        if status["local_game_running"] == false {
            break;
        }
        assert!(Instant::now() < deadline, "fixture did not exit: {status}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let root = mygs_store_steam::default_root().unwrap();
    mygs_store_steam::policy::save_game_preference(
        &root,
        "620",
        Some(mygs_store_steam::policy::Preference::Standalone),
    )
    .unwrap();
    let (status, _, _) = host.api_call(json!({"method":"POST", "path":"/mygs/internal/resolve-launch", "client":{"id":PHONE}, "body":{"game":sha256_hex("steam:620")}})).await;
    assert_eq!(status, 409);
    host.shutdown().await.unwrap();
}

/// The registry over control, writes through the owning store, changes published.
#[tokio::test(flavor = "multi_thread")]
async fn settings_registry_resolves_sets_and_publishes() {
    const GAME: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    let mut host = started(false, Some(prefs_with_port(49188))).await;
    let ini = host.profile.join("streaming.ini");
    let defs = host.op(json!({"type": "settings.definitions"})).await;
    assert_eq!(defs["ok"], true);
    let keys: Vec<&str> = defs["definitions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["key"].as_str())
        .collect();
    assert!(keys.contains(&"hosting.port") && keys.contains(&"display.resolution"));

    let resolve = |game: Option<&str>| {
        let mut request = json!({"type": "settings.resolve", "deviceValues": {"display.fps": 90}});
        if let Some(game) = game {
            request["gameId"] = json!(game);
        }
        request
    };
    let values = host.op(resolve(None)).await;
    assert_eq!(
        values["values"]["hosting.port"],
        json!({"value": 49188, "source": "host"})
    );
    assert_eq!(
        values["values"]["display.fps"],
        json!({"value": 90, "source": "device"})
    );

    let set = |key: &str, scope: &str, game: Option<&str>, value: Value| {
        let mut request =
            json!({"type": "settings.set", "key": key, "scope": scope, "value": value});
        if let Some(game) = game {
            request["gameId"] = json!(game);
        }
        request
    };
    let before = fs::read(&ini).unwrap();
    for (request, error) in [
        (
            set("hosting.port", "host", None, json!(80)),
            "invalid-value",
        ),
        (
            set("hosting.port", "game", Some(GAME), json!(50000)),
            "out-of-scope",
        ),
        (
            set("hosting.port", "host", Some(GAME), json!(50000)),
            "out-of-scope",
        ),
        (
            set("display.fps", "device", None, json!(60)),
            "device-owned",
        ),
        (
            set("compatibility.esync", "host", None, json!(false)),
            "retired-setting",
        ),
        (set("nope", "host", None, json!(1)), "unknown-setting"),
        (
            set("input.virtual_pad", "host", None, json!("xbox")),
            "out-of-scope",
        ),
        (
            set("input.virtual_pad", "game", Some(GAME), json!("plain")),
            "invalid-value",
        ),
    ] {
        assert_eq!(host.op(request).await, json!({"ok": false, "error": error}));
    }
    assert_eq!(
        fs::read(&ini).unwrap(),
        before,
        "a refused write writes nothing"
    );

    assert_eq!(
        host.op(set("hosting.port", "host", None, json!(50000)))
            .await,
        json!({"ok": true, "revision": 1})
    );
    assert!(fs::read_to_string(&ini).unwrap().contains("port=50000"));
    assert_eq!(
        host.op(json!({"type": "get-preferences"})).await["port"],
        50000
    );
    let args = set(
        "compatibility.launch_arguments",
        "game",
        Some(GAME),
        json!(["-dx11"]),
    );
    assert_eq!(host.op(args).await["ok"], true);
    let parallel = set("downloads.parallel", "host", None, json!(5));
    assert_eq!(host.op(parallel).await["ok"], true);

    let values = host.op(resolve(Some(GAME))).await;
    assert_eq!(values["revision"], 3);
    assert_eq!(values["values"]["hosting.port"]["value"], 50000);
    assert_eq!(values["values"]["downloads.parallel"]["value"], 5);
    assert_eq!(
        values["values"]["compatibility.launch_arguments"],
        json!({"value": ["-dx11"], "source": "game"})
    );
    let changes = host
        .op(json!({"type": "settings.changes", "since": 1}))
        .await;
    assert_eq!(changes["complete"], true);
    let changed: Vec<&str> = changes["changes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["key"].as_str())
        .collect();
    assert_eq!(
        changed,
        ["compatibility.launch_arguments", "downloads.parallel"]
    );
    host.shutdown().await.unwrap();
}

async fn ready_host() -> Host {
    let host = started(true, Some(prefs_with_port(free_udp_port()))).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    host
}

/// The `playing` events the stub worker heard.
fn playing_events(host: &Host) -> Vec<String> {
    fs::read_to_string(host.profile.join("stub-playing"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

async fn eventually<F: std::future::Future<Output = bool>>(
    limit: Duration,
    what: &str,
    mut check: impl FnMut() -> F,
) {
    let deadline = Instant::now() + limit;
    while !check().await {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The group stored under a profile, with members this test adds by name and kind.
struct Members {
    group: mygs_host::group::GroupOwner,
    ids: Vec<(String, String)>,
    at: u64,
}

impl Members {
    fn new(profile: &Path) -> Self {
        let identity =
            mss_transport::ServerIdentity::load_or_create(profile.join("identity")).unwrap();
        Members {
            group: mygs_host::group::GroupOwner::open(profile, &identity).unwrap(),
            ids: Vec::new(),
            at: 1,
        }
    }
    /// A new member's client id.
    fn add(&mut self, name: &str, kind: mygs_host::feature::DeviceKind) -> String {
        use mss_transport::group::{DeviceKey, Payload};
        let identity = mss_transport::ServerIdentity::generate().unwrap();
        let card = DeviceKey::from_identity(&identity)
            .unwrap()
            .card(name, kind);
        let device = identity.fingerprint();
        self.at += 1;
        let payload = if self.group.group_id().is_none() {
            let me = self
                .group
                .card("Test Host", mygs_host::feature::DeviceKind::Computer);
            Payload::Create {
                founders: [me, card],
                group_name: "Home".into(),
            }
        } else {
            Payload::Add { device: card }
        };
        let subject = self.group.group_id().map(|_| device.clone());
        self.group.sign(subject, payload, self.at).unwrap();
        let client = mygs_host::group::client_id(&device);
        self.ids.push((client.clone(), device));
        client
    }
    fn remove(&mut self, client: &str) {
        let device = self
            .ids
            .iter()
            .find(|(c, _)| c == client)
            .unwrap()
            .1
            .clone();
        self.at += 1;
        self.group
            .sign(Some(device), mss_transport::group::Payload::Remove, self.at)
            .unwrap();
    }
}

/// A paired device reads who plays the running game, and its instance id, from the
/// worker's roster (A7a). Only GET, only paired devices; names, never device ids.
#[tokio::test(flavor = "multi_thread")]
async fn paired_devices_read_the_controller_roster() {
    let mut host = ready_host().await;
    let mut group = Members::new(&host.native());
    let laptop = group.add("studybook", mygs_host::feature::DeviceKind::Computer);
    let tv = group.add("Living room", mygs_host::feature::DeviceKind::Tv);
    let gone = group.add("Old laptop", mygs_host::feature::DeviceKind::Computer);
    let call = |id: &str, method: &str| json!({"method": method, "path": "/mygs/v1/controller-session", "client": {"id": id, "name": "spoofed"}, "body": null});
    let read = |id: &str| {
        let request = call(id, "GET");
        let host = &host;
        async move {
            let (code, _, body) = host.api_call(request).await;
            (code, serde_json::from_slice::<Value>(&body).unwrap())
        }
    };
    assert_eq!(read(&laptop).await, (200, json!({"state": "idle"})));
    let roster = json!({"instance": "ab12cd", "game": null, "screen": tv,
        "players": [{"player": 1, "family": "xbox", "device": tv},
            {"player": 2, "family": "dualsense", "device": laptop}],
        "attached": [laptop]});
    fs::write(host.profile.join("stub-roster"), roster.to_string()).unwrap();
    eventually(Duration::from_secs(6), "roster never published", || async {
        read(&laptop).await.1["state"] == "running"
    })
    .await;
    let (code, shown) = read(&laptop).await;
    assert_eq!(code, 200);
    assert_eq!(
        shown,
        json!({"state": "running", "instance": "ab12cd", "game": null, "host": "Test Host",
            "screen": "Living room", "screen_yours": false, "joined": true, "roster": null, "players": [
                {"player": 1, "family": "xbox", "device": "Living room", "yours": false, "host": false},
                {"player": 2, "family": "dualsense", "device": "studybook", "yours": true, "host": false}]})
    );
    assert!(!shown.to_string().contains(&tv), "no device ids");
    assert_eq!(read(&tv).await.1["joined"], false);
    // Reads only; an unknown or removed device is refused; no client is a bad request.
    let (code, _, body) = host.api_call(call(&laptop, "POST")).await;
    assert_eq!(
        (code, serde_json::from_slice::<Value>(&body).unwrap()),
        (405, json!({"error": "method-not-allowed"}))
    );
    let stranger = "00000000-0000-4000-8000-0000000000ff";
    assert_eq!(read(stranger).await, (403, json!({"error": "not-paired"})));
    group.remove(&gone);
    assert_eq!(read(&gone).await, (403, json!({"error": "not-paired"})));
    // No client is this host's own app: every player, none of them its own.
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/controller-session", "body": null}))
        .await;
    let local: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(code, 200);
    assert_eq!(local["instance"], "ab12cd");
    assert_eq!(local["joined"], false);
    assert_eq!(local["players"][1]["device"], "studybook");
    assert_eq!(local["players"][1]["yours"], false);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_daemon_tells_the_worker_when_a_game_is_played() {
    let mut host = ready_host().await;
    let playing = |host: &Host| {
        playing_events(host)
            .into_iter()
            .filter(|e| e.starts_with("playing"))
            .collect::<Vec<_>>()
    };
    // Once at worker start.
    until(Duration::from_secs(5), "playing at start", || {
        playing(&host) == ["playing false"]
    })
    .await;
    fs::write(host.profile.join("stub-running"), "a".repeat(64)).unwrap();
    until(Duration::from_secs(5), "playing true", || {
        playing(&host).last().map(String::as_str) == Some("playing true")
    })
    .await;
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    until(Duration::from_secs(5), "playing false", || {
        playing(&host).last().map(String::as_str) == Some("playing false")
    })
    .await;
    // Only changes are sent.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        playing(&host),
        ["playing false", "playing true", "playing false"]
    );
    host.shutdown().await.unwrap();
}

fn png_of(width: u32, height: u32) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    data.extend(width.to_be_bytes());
    data.extend(height.to_be_bytes());
    data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    data
}

/// The `cover` kind passes the daemon's route check and reaches the library; `logo` does not.
#[tokio::test(flavor = "multi_thread")]
async fn cover_art_reaches_the_library_through_the_api_router() {
    let f = fixture();
    let tall = png_of(300, 450);
    fs::write(f.data.join("games/astro.png"), &tall).unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let get = |kind: &str| json!({"method": "GET", "path": format!("/mygs/v1/art/{PS5}/{kind}")});
    let (code, header, body) = host.api_call(get("cover")).await;
    assert_eq!((code, body.as_slice()), (200, tall.as_slice()), "{header}");
    let (code, _, body) = host.api_call(get("logo")).await;
    assert_eq!(
        (code, String::from_utf8_lossy(&body).as_ref()),
        (404, r#"{"error":"no-art"}"#)
    );
    // A game without a portrait cover: the library's own answer, not the router's.
    let doom = format!("/mygs/v1/art/{}/cover", rom_hash(b"local:doom"));
    let (code, _, body) = host.api_call(json!({"method": "GET", "path": doom})).await;
    assert_eq!(
        (code, String::from_utf8_lossy(&body).as_ref()),
        (404, r#"{"error":"no-art"}"#)
    );
    host.shutdown().await.unwrap();
}

/// Lookup step 4: a local game with no art of its own is served the cover the cover-by-name
/// cache holds for its name, through the api router. The route only reads the cache.
#[tokio::test(flavor = "multi_thread")]
async fn cover_route_serves_cached_source_cover() {
    use mygs_host::host_library::{CoverCache, name_key};
    let f = fixture();
    let doom = f.base.join("doom");
    let games = json!({"games": [
        {"key": "portal2", "name": "Portal 2", "executable": doom.join("doom"), "cwd": doom},
        {"key": "h1z1", "name": "H1Z1: Test Server", "executable": doom.join("doom"), "cwd": doom},
        {"key": "doom", "name": "Doom", "executable": doom.join("doom"), "cwd": doom},
    ]});
    fs::write(&f.inputs.local_games, games.to_string()).unwrap();
    let tall = png_of(300, 450);
    let cache = CoverCache::new(f.inputs.cover_cache());
    cache.store(&name_key("Portal 2"), Some(&tall));
    cache.store(&name_key("H1Z1: Test Server"), None);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let cover = |key: &str| {
        let path = format!(
            "/mygs/v1/art/{}/cover",
            rom_hash(format!("local:{key}").as_bytes())
        );
        json!({"method": "GET", "path": path})
    };
    let (code, header, body) = host.api_call(cover("portal2")).await;
    assert_eq!((code, body.as_slice()), (200, tall.as_slice()), "{header}");
    assert_eq!(header["content_type"], "image/png");
    for key in ["h1z1", "doom"] {
        let (code, _, body) = host.api_call(cover(key)).await;
        assert_eq!(
            (code, String::from_utf8_lossy(&body).as_ref()),
            (404, r#"{"error":"no-art"}"#),
            "{key}"
        );
    }
    // `icon` does not take a cover by name.
    let icon = format!("/mygs/v1/art/{}/icon", rom_hash(b"local:portal2"));
    let (code, _, _) = host.api_call(json!({"method": "GET", "path": icon})).await;
    assert_eq!(code, 404);
    host.shutdown().await.unwrap();
}

/// Counts release-list requests; answers them with GitHub's rate limit while `limited`.
struct CountingFetch {
    inner: DirFetch,
    lists: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    limited: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl mygs_extension::install::Fetch for CountingFetch {
    fn bytes(&self, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        use std::sync::atomic::Ordering::SeqCst;
        if url.contains("/releases?") {
            self.lists.fetch_add(1, SeqCst);
            if self.limited.load(SeqCst) {
                let until = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + 3600;
                return Err(mygs_extension::install::RateLimited {
                    until: Some(until),
                    github: true,
                }
                .into());
            }
        }
        self.inner.bytes(url, limit)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> anyhow::Result<()> {
        self.inner.file(url, dest, limit)
    }
}

struct Counting {
    lists: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    limited: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Counting {
    fn count(&self) -> usize {
        self.lists.load(std::sync::atomic::Ordering::SeqCst)
    }
}

fn counting_installer(
    gh: PathBuf,
    checks: host_daemon::extension_updates::CheckTiming,
) -> (host_daemon::extensions::InstallerConfig, Counting) {
    let counting = Counting {
        lists: Default::default(),
        limited: Default::default(),
    };
    let config = host_daemon::extensions::InstallerConfig {
        fetch: std::sync::Arc::new(CountingFetch {
            inner: DirFetch(gh),
            lists: counting.lists.clone(),
            limited: counting.limited.clone(),
        }),
        checks,
        ..fixture_installer_config(PathBuf::new())
    };
    (config, counting)
}

async fn update_notifications(host: &Host) -> Vec<Value> {
    host.op(json!({"type": "notifications.list"})).await["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["key"] == "extension-update:testemu")
        .cloned()
        .collect()
}

/// `[[channels]]` of a test project: Stable releases and Testing pre-releases tagged `-beta.<n>`.
const TESTING_CHANNELS: &str = "[[channels]]\nid = \"stable\"\nname = \"Stable\"\ntag = '^v\\d+\\.\\d+\\.\\d+$'\nprerelease = false\ndefault = true\n\
    [[channels]]\nid = \"testing\"\nname = \"Testing\"\ntag = '-beta\\.\\d+$'\nprerelease = true\n";

/// Channels, the stored release list, skip and the update notification (posted once,
/// resolved by a skip, posted again for a newer version).
#[tokio::test(flavor = "multi_thread")]
async fn extension_releases_channels_skip_and_one_notification() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    publish_release(&f.base, "testemu", "1.1.0-beta.1", &"b".repeat(40), true);
    publish_channels(&f.base, "testemu", "1.1.0-beta.1", TESTING_CHANNELS);
    let (installer, counting) = counting_installer(gh, Default::default());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;

    // Nothing stored yet and no request made: the installed manifest declares no channels,
    // so only the implicit Stable one is listed.
    let stored = host
        .op(json!({"type": "extensions.releases", "id": "testemu"}))
        .await;
    assert_eq!(
        stored,
        json!({"ok": true, "channel": "stable", "channels": [{"id": "stable", "name": "Stable", "default": true, "prerelease": false}],
            "releases": [], "installed": {"version": "1.0.0", "prerelease": false}}),
    );
    assert_eq!(counting.count(), 0);

    let refreshed = host
        .op(json!({"type": "extensions.releases", "id": "testemu", "refresh": true}))
        .await;
    assert_eq!(counting.count(), 1);
    // The channels the manifest at the newest tag declares, in its order.
    assert_eq!(
        refreshed["channels"][0]["newest"]["tag"], "v1.0.0",
        "{refreshed}"
    );
    assert_eq!(
        (
            &refreshed["channels"][1]["id"],
            &refreshed["channels"][1]["name"],
            &refreshed["channels"][1]["default"],
            &refreshed["channels"][1]["prerelease"],
            &refreshed["channels"][1]["newest"]["tag"]
        ),
        (
            &json!("testing"),
            &json!("Testing"),
            &json!(false),
            &json!(true),
            &json!("v1.1.0-beta.1")
        )
    );
    assert_eq!(refreshed["channels"].as_array().unwrap().len(), 2);
    assert_eq!(
        refreshed["releases"][0],
        json!({"tag": "v1.1.0-beta.1", "version": "1.1.0-beta.1", "channel": "testing", "published_at": "2026-11-01T00:01:00Z",
            "prerelease": true, "installable": true, "notes_url": "https://github.com/o/r/releases/tag/v1.1.0-beta.1"})
    );
    assert_eq!(
        refreshed["installed"],
        json!({"version": "1.0.0", "tag": "v1.0.0", "prerelease": false})
    );
    assert!(refreshed.get("update").is_none() && refreshed["checked_at"].is_string());
    assert!(update_notifications(&host).await.is_empty());

    let offered = host
        .agree(
            &json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.1.0-beta.1"}),
        )
        .await;
    assert_eq!(offered["commit"], "b".repeat(40), "{offered}");
    let testing = host
        .op(json!({"type": "extensions.set_channel", "id": "testemu", "channel": "testing"}))
        .await;
    assert_eq!(
        (&testing["channel"], &testing["update"]),
        (
            &json!("testing"),
            &json!({"version": "1.1.0-beta.1", "tag": "v1.1.0-beta.1", "channel": "testing", "prerelease": true, "agreed": offered})
        ),
        "{testing}"
    );
    assert_eq!(
        fs::read_to_string(host.f.inputs.extensions.join("testemu/.channel")).unwrap(),
        "testing"
    );
    // A second check finds the same version: still one notification, not a repeat.
    host.op(json!({"type": "extensions.check_updates"})).await;
    let posted = update_notifications(&host).await;
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(
        (
            &posted[0]["title"],
            &posted[0]["body"],
            &posted[0]["count"],
            &posted[0]["resolved"],
            &posted[0]["action"]
        ),
        (
            &json!("Test 1.1.0-beta.1 is available"),
            &json!("Testing channel"),
            &json!(1),
            &json!(false),
            &json!({"kind": "extension_update", "target": {"id": "testemu", "tag": "v1.1.0-beta.1", "version": "1.1.0-beta.1", "prerelease": true, "agreed": offered}})
        )
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(
        list["extensions"][0]["update"]["version"], "1.1.0-beta.1",
        "{list}"
    );

    let skipped = host
        .op(json!({"type": "extensions.skip_update", "id": "testemu", "version": "1.1.0-beta.1"}))
        .await;
    assert_eq!(skipped["skipped"], "1.1.0-beta.1", "{skipped}");
    assert!(skipped.get("update").is_none(), "{skipped}");
    assert_eq!(update_notifications(&host).await[0]["resolved"], true);
    host.op(json!({"type": "extensions.check_updates"})).await;
    assert_eq!(
        update_notifications(&host).await.len(),
        1,
        "a skipped version is not offered again"
    );

    // A newer stable release: Testing follows it (newer than the newest beta).
    publish_release(&host.f.base, "testemu", "1.2.0", &"c".repeat(40), false);
    publish_channels(&host.f.base, "testemu", "1.2.0", TESTING_CHANNELS);
    let newer = host
        .op(json!({"type": "extensions.releases", "id": "testemu", "refresh": true}))
        .await;
    assert_eq!(newer["update"]["version"], "1.2.0", "{newer}");
    assert_eq!(newer["channels"][1]["newest"]["tag"], "v1.2.0");
    assert_eq!(newer["update"]["channel"], "stable");
    let posted = update_notifications(&host).await;
    assert_eq!(posted.len(), 2);
    let open: Vec<_> = posted.iter().filter(|n| n["resolved"] == false).collect();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["title"], "Test 1.2.0 is available");

    let fail = |e: &str| json!({"ok": false, "error": e});
    // Only a declared channel can be followed; the stored one is unchanged.
    for unknown in ["alpha", "beta", "nightly", "Not An Id"] {
        assert_eq!(
            host.op(json!({"type": "extensions.set_channel", "id": "testemu", "channel": unknown}))
                .await,
            fail("Unknown channel.")
        );
    }
    assert_eq!(
        fs::read_to_string(host.f.inputs.extensions.join("testemu/.channel")).unwrap(),
        "testing"
    );
    assert_eq!(
        host.op(json!({"type": "extensions.releases", "id": "nope"}))
            .await,
        fail("The emulator is not installed.")
    );
    assert_eq!(
        host.op(json!({"type": "extensions.skip_update", "id": "testemu"}))
            .await,
        fail("Invalid request.")
    );
    host.shutdown().await.unwrap();
}

/// GitHub's rate limit stops checks: no request until it ends, no notification.
#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_stops_update_checks() {
    use std::sync::atomic::Ordering::SeqCst;
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    publish_extension(&f.base, "testemu", "1.1.0");
    let (installer, counting) = counting_installer(gh, Default::default());
    counting.limited.store(true, SeqCst);
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    let first = host.op(json!({"type": "extensions.check_updates"})).await;
    assert_eq!(
        first["updates"]["testemu"]["code"], "rate-limited",
        "{first}"
    );
    assert_eq!(counting.count(), 1);
    let again = host
        .op(json!({"type": "extensions.releases", "id": "testemu", "refresh": true}))
        .await;
    assert_eq!(again["error"], "rate-limited", "{again}");
    assert_eq!(
        host.op(json!({"type": "extensions.check_updates", "id": "testemu"}))
            .await["ok"],
        false
    );
    assert_eq!(counting.count(), 1, "no request while the limit lasts");
    assert!(update_notifications(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

async fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The daily loop: first check shortly after start (here 2 s, so the launch lands first even
/// under a loaded suite), not while a game owns the host, then not again within the day.
#[tokio::test(flavor = "multi_thread")]
async fn the_update_loop_waits_for_the_game_and_checks_once_a_day() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    publish_extension(&f.base, "testemu", "1.1.0");
    put(&f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let checks = host_daemon::extension_updates::CheckTiming {
        first: Duration::from_secs(2),
        every: Duration::from_secs(86_400),
        retry: Duration::from_millis(100),
    };
    let (installer, counting) = counting_installer(gh, checks);
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": rom_hash(b"local:doom")}))
            .await["ok"],
        true
    );
    tokio::time::sleep(Duration::from_millis(2600)).await;
    assert_eq!(counting.count(), 0, "no check while a game owns the host");
    assert_eq!(host.op(json!({"type": "stop-game"})).await["ok"], true);
    wait_for("the loop never checked", || counting.count() == 1).await;
    let notified = {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let n = update_notifications(&host).await;
            if !n.is_empty() || Instant::now() > deadline {
                break n;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    assert_eq!(notified.len(), 1);
    assert_eq!(notified[0]["title"], "Test 1.1.0 is available");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(counting.count(), 1, "one check a day");
    host.shutdown().await.unwrap();
}

/// A check stored less than a day ago is not repeated after a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_does_not_check_again_within_the_day() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let checked_at = {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let out = std::process::Command::new("date")
            .args(["-u", "-d", &format!("@{secs}"), "+%Y-%m-%dT%H:%M:%SZ"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    fs::write(
        f.inputs.extensions.join("testemu/.update.json"),
        json!({"available": false, "version": "1.0.0", "checked_at": checked_at}).to_string(),
    )
    .unwrap();
    let checks = host_daemon::extension_updates::CheckTiming {
        first: Duration::from_millis(100),
        every: Duration::from_secs(86_400),
        retry: Duration::from_millis(100),
    };
    let (installer, counting) = counting_installer(gh, checks);
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(counting.count(), 0);
    host.shutdown().await.unwrap();
}

/// Wait until job `id` has finished; returns its record.
async fn finished_job(host: &Host, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let jobs = host.op(json!({"type": "jobs.list"})).await;
        let job = jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == id)
            .cloned();
        if let Some(job) = job.filter(|j| {
            matches!(
                j["phase"]["state"].as_str(),
                Some("completed" | "failed" | "cancelled")
            )
        }) {
            return job;
        }
        assert!(Instant::now() < deadline, "job {id} never finished");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn installed_version(host: &Host) -> Value {
    host.op(json!({"type": "extensions.list"})).await["extensions"][0]["version"].clone()
}

/// `install_release` runs as a job: update, change back to an older version (the newer one is
/// offered again), a checksum mismatch, and refusals.
#[tokio::test(flavor = "multi_thread")]
async fn install_release_runs_as_a_job_and_allows_older_versions() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    publish_release(&f.base, "testemu", "1.1.0", &"c".repeat(40), false);
    put(&f.base, "doom/doom", b"#!/bin/sh\nexec sleep 60\n");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh.clone()),
    ))
    .await;
    let fail = |e: &str| json!({"ok": false, "error": e});
    assert_eq!(
        host.agreed_op(
            json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.1.0"})
        )
        .await,
        fail("Confirm that the emulator's code runs as your user.")
    );
    assert_eq!(
        host.agreed_op(json!({"type": "extensions.install_release", "id": "nope", "tag": "v1.1.0", "confirm_runs_as_user": true}))
            .await,
        fail("The emulator is not installed.")
    );
    host.op(json!({"type": "extensions.releases", "id": "testemu", "refresh": true}))
        .await;
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let started = host
        .agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.1.0", "confirm_runs_as_user": true}))
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(
        (
            &job["kind"],
            &job["store"],
            &job["title"],
            &job["phase"]["state"]
        ),
        (
            &json!("extension-install"),
            &json!("extensions"),
            &json!("Test 1.1.0"),
            &json!("completed")
        ),
        "{job}"
    );
    assert_eq!(
        job["payload"]["extension"],
        json!({"id": "testemu", "name": "Test", "version": "1.1.0", "tag": "v1.1.0", "channel": "stable"})
    );
    let steps: Vec<_> = job["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h[1].as_str().unwrap().to_owned())
        .collect();
    for step in ["Downloading", "Checking", "Installing", "Completed"] {
        assert!(steps.iter().any(|s| s == step), "{steps:?}");
    }
    assert!(
        job["progress"]["done"].as_u64().is_some()
            && job["progress"]["done"] == job["progress"]["total"],
        "{job}"
    );
    assert_eq!(installed_version(&host).await, "1.1.0");
    let source: Value = serde_json::from_slice(
        &fs::read(host.f.inputs.extensions.join("testemu/.source.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        (&source["tag"], &source["channel"]),
        (&json!("v1.1.0"), &json!("stable"))
    );

    // Back to the older version (the previous one): the newer version is offered again.
    fs::write(host.f.data.join("version"), "1.0.0").unwrap();
    let started = host
        .agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.0.0", "confirm_runs_as_user": true}))
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(installed_version(&host).await, "1.0.0");
    let offered = host
        .op(json!({"type": "extensions.releases", "id": "testemu"}))
        .await;
    assert_eq!(offered["update"]["version"], "1.1.0", "{offered}");

    // An older version that is not kept on disk is downloaded.
    publish_release(&host.f.base, "testemu", "0.9.0", &"d".repeat(40), false);
    fs::write(host.f.data.join("version"), "0.9.0").unwrap();
    // A requested channel the emulator does not declare is stored as its default one.
    let started = host
        .agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v0.9.0", "channel": "nightly", "confirm_runs_as_user": true}))
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(installed_version(&host).await, "0.9.0");
    assert_eq!(job["payload"]["extension"]["channel"], "stable", "{job}");
    assert_eq!(
        fs::read_to_string(host.f.inputs.extensions.join("testemu/.channel")).unwrap(),
        "stable"
    );

    // A package that does not match its checksum installs nothing.
    let name = format!("testemu-1.1.0-{}.tar.zst", std::env::consts::ARCH);
    fs::write(
        gh.join(format!("dl/{name}.sha256/_")),
        format!("{}  {name}\n", "0".repeat(64)),
    )
    .unwrap();
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let pruned = host.f.inputs.extensions.join("testemu/1.1.0");
    assert!(!pruned.exists(), "only current and previous are kept");
    let started = host
        .agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.1.0", "confirm_runs_as_user": true}))
        .await;
    let refused = started["job_id"].as_str().unwrap();
    let job = job_in_phase(&host, refused, "needs_owner", None).await;
    assert_eq!(job["last_error_code"], "release-checksum-mismatch", "{job}");
    assert_eq!(installed_version(&host).await, "0.9.0");

    // The refused job waits for the owner and does not stop another version's install.
    fs::write(host.f.data.join("version"), "1.0.0").unwrap();
    let started = host
        .agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.0.0", "confirm_runs_as_user": true}))
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(installed_version(&host).await, "1.0.0");
    host.op(json!({"type": "jobs.cancel", "id": refused})).await;
    job_in_phase(&host, refused, "cancelled", None).await;

    // Refused while a game owns the host.
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": rom_hash(b"local:doom")}))
            .await["ok"],
        true
    );
    assert_eq!(
        host.agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.0.0", "confirm_runs_as_user": true}))
            .await["error"]["code"],
        "host-busy"
    );
    assert_eq!(host.op(json!({"type": "stop-game"})).await["ok"], true);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn install_release_job_preserves_update_required_code() {
    let f = fixture();
    let gh = publish_release(&f.base, "testemu", "1.1.0", &"c".repeat(40), false);
    // Keep protocol 2 in the repository manifest and put protocol 1 inside the package,
    // so the failure comes from the installer after the package has been checked.
    let tree = f.base.join("fx-testemu/old-protocol-tree");
    put(
        &tree,
        "myextension.toml",
        test_manifest("testemu", "1.1.0")
            .replace("protocol = 2", "protocol = 1")
            .as_bytes(),
    );
    let name = format!("testemu-1.1.0-{}.tar.zst", std::env::consts::ARCH);
    let package = gh.join(format!("dl/{name}/_"));
    assert!(
        std::process::Command::new("tar")
            .args(["--zstd", "-cf"])
            .arg(&package)
            .arg("-C")
            .arg(&tree)
            .arg(".")
            .status()
            .unwrap()
            .success()
    );
    let bytes = fs::read(&package).unwrap();
    fs::write(
        gh.join(format!("dl/{name}.sha256/_")),
        format!("{}  {name}\n", sha256_hex_bytes(&bytes)),
    )
    .unwrap();
    let tag = gh.join("api/repos/o/r/releases/tags/v1.1.0/_");
    let mut release: Value = serde_json::from_slice(&fs::read(&tag).unwrap()).unwrap();
    release["assets"][0]["size"] = json!(bytes.len());
    fs::write(tag, release.to_string()).unwrap();

    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let started = host
        .agreed_op(
            json!({"type": "extensions.install_release", "id": "testemu",
        "tag": "v1.1.0", "confirm_runs_as_user": true}),
        )
        .await;
    assert_eq!(started["ok"], true, "{started}");
    let id = started["job_id"].as_str().unwrap();
    let job = finished_job(&host, id).await;
    assert_eq!(job["phase"]["state"], "failed", "{job}");
    assert_eq!(job["last_error"], "conflict", "{job}");
    assert_eq!(job["last_error_code"], "update-required", "{job}");
    assert_eq!(installed_version(&host).await, "1.0.0");

    let mut gone = host
        .agree(&json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.1.0"}))
        .await;
    gone["tag"] = json!("v9.9.9");
    let generic = host
        .op(
            json!({"type": "extensions.install_release", "id": "testemu",
        "tag": "v9.9.9", "confirm_runs_as_user": true, "agreed": gone}),
        )
        .await;
    assert_eq!(generic["ok"], true, "{generic}");
    let generic = finished_job(&host, generic["job_id"].as_str().unwrap()).await;
    assert_eq!(generic["phase"]["state"], "failed", "{generic}");
    assert!(generic.get("last_error_code").is_none(), "{generic}");
    assert_eq!(installed_version(&host).await, "1.0.0");
    host.shutdown().await.unwrap();

    let registry = mygs_host::operations::transfers::Registry::open(
        mygs_library::layout::data(&host.f.inputs.data_home).join("jobs"),
        Default::default(),
        std::sync::Arc::new(mygs_host::operations::transfers::SystemClock),
    )
    .unwrap();
    let reopened = serde_json::to_value(registry.get(id).unwrap()).unwrap();
    assert_eq!(reopened["last_error"], "conflict");
    assert_eq!(reopened["last_error_code"], "update-required");
    let generic = registry.get(generic["id"].as_str().unwrap()).unwrap();
    assert!(generic.last_error_code.is_none());
}

/// A first install from a URL saves the chosen channel.
#[tokio::test(flavor = "multi_thread")]
async fn install_release_installs_a_new_emulator_from_a_url() {
    let f = fixture();
    let gh = publish_extension(&f.base, "newemu", "0.1.0");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let started = host
        .agreed_op(json!({"type": "extensions.install_release", "url": "https://github.com/o/r", "tag": "v0.1.0", "channel": "testing", "confirm_runs_as_user": true}))
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(job["title"], "r 0.1.0");
    let root = host.f.inputs.extensions.join("newemu");
    assert_eq!(fs::read_to_string(root.join(".current")).unwrap(), "0.1.0");
    assert_eq!(
        fs::read_to_string(root.join(".channel")).unwrap(),
        "testing"
    );
    // Without a choice no channel is recorded (the emulator's default applies), never a
    // fixed `stable`.
    let mut gone = host
        .agree(&json!({"type": "extensions.install_release", "url": "https://github.com/o/r", "tag": "v0.1.0"}))
        .await;
    gone["tag"] = json!("v9.9.9");
    let started = host
        .op(json!({"type": "extensions.install_release", "url": "https://github.com/o/r", "tag": "v9.9.9", "confirm_runs_as_user": true, "agreed": gone}))
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["payload"]["extension"]["channel"], Value::Null, "{job}");
    assert_eq!(
        host.agreed_op(json!({"type": "extensions.install_release", "url": "http://github.com/o/r", "tag": "v0.1.0", "confirm_runs_as_user": true}))
            .await["ok"],
        false
    );
    host.shutdown().await.unwrap();
}

/// A download that waits for `open`, or stops once cancelled.
struct CancellableFetch {
    inner: DirFetch,
    open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    started: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl mygs_extension::install::Fetch for CancellableFetch {
    fn bytes(&self, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        self.inner.bytes(url, limit)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> anyhow::Result<()> {
        self.inner.file(url, dest, limit)
    }
    fn file_progress(
        &self,
        url: &str,
        dest: &Path,
        limit: u64,
        progress: &dyn Fn(u64),
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        fs::write(dest, b"partial").unwrap();
        progress(7);
        self.started.store(true, SeqCst);
        while !self.open.load(SeqCst) {
            if cancelled() {
                return Err(mygs_extension::install::Cancelled.into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.inner.file(url, dest, limit)
    }
}

/// A cancel during the download leaves the installed version and no staging folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_install_job_changes_nothing() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    };
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    publish_release(&f.base, "testemu", "1.1.0", &"c".repeat(40), false);
    let (open, started) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let installer = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(CancellableFetch {
            inner: DirFetch(gh),
            open: open.clone(),
            started: started.clone(),
        }),
        ..fixture_installer_config(PathBuf::new())
    };
    // A failed assert must not leave the fake download blocking the runtime's shutdown.
    struct Release(Arc<AtomicBool>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.store(true, SeqCst);
        }
    }
    let _release = Release(open.clone());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let reply = host
        .agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.1.0", "confirm_runs_as_user": true}))
        .await;
    let id = reply["job_id"].as_str().unwrap().to_owned();
    wait_for("the download never started", || started.load(SeqCst)).await;
    let running = host.op(json!({"type": "jobs.list"})).await;
    let job = &running["jobs"].as_array().unwrap()[0];
    assert_eq!(
        (&job["status"], &job["progress"]["done"]),
        (&json!("Downloading"), &json!(7)),
        "{job}"
    );
    assert_eq!(
        host.op(json!({"type": "jobs.cancel", "id": id})).await["ok"],
        true
    );
    let job = finished_job(&host, &id).await;
    assert_eq!(job["phase"]["state"], "cancelled", "{job}");
    assert_eq!(installed_version(&host).await, "1.0.0");
    let left: Vec<_> = fs::read_dir(host.f.inputs.extensions.join("testemu"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".staging-") || n == "1.1.0")
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
    open.store(true, SeqCst);
    host.shutdown().await.unwrap();
}

/// An offer stored by an older host (no tag, no notification then) is notified once; the list
/// carries tag and channel; removing the emulator resolves the notification.
#[tokio::test(flavor = "multi_thread")]
async fn an_offer_from_an_older_host_is_notified_once() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    publish_extension(&f.base, "testemu", "1.1.0");
    fs::write(
        f.inputs.extensions.join("testemu/.update.json"),
        json!({"available": true, "version": "1.1.0", "checked_at": "2026-11-15T16:02:56Z"})
            .to_string(),
    )
    .unwrap();
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    host.op(json!({"type": "extensions.check_updates"})).await;
    host.op(json!({"type": "extensions.check_updates"})).await;
    let posted = update_notifications(&host).await;
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(
        (&posted[0]["title"], &posted[0]["count"]),
        (&json!("Test 1.1.0 is available"), &json!(1))
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    let update = &list["extensions"][0]["update"];
    assert_eq!(
        (&update["version"], &update["tag"], &update["channel"]),
        (&json!("1.1.0"), &json!("v1.1.0"), &json!("stable")),
        "{update}"
    );
    assert_eq!(
        host.op(json!({"type": "extensions.remove", "id": "testemu"}))
            .await["ok"],
        true
    );
    assert_eq!(update_notifications(&host).await[0]["resolved"], true);
    host.shutdown().await.unwrap();
}

/// A release whose packaged manifest names another version is refused (no source build, no
/// other package) and not offered again.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_whose_manifest_names_another_version_is_refused() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let sha = "e".repeat(40);
    publish_release(&f.base, "testemu", "1.3.0", &sha, false);
    // The manifest at the tag was not bumped.
    let raw = gh.join(format!("raw/o/r/{sha}/myextension.toml/_"));
    let text = fs::read_to_string(&raw)
        .unwrap()
        .replace("version = \"1.3.0\"", "version = \"1.2.9\"");
    fs::write(&raw, text).unwrap();
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let listed = host
        .op(json!({"type": "extensions.releases", "id": "testemu", "refresh": true}))
        .await;
    // The check reads the release it would offer, and offers this one no more.
    assert!(listed.get("update").is_none(), "{listed}");
    assert_eq!(listed["releases"][0]["installable"], false, "{listed}");
    let mut agreed = host
        .agree(&json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.0.0"}))
        .await;
    agreed["tag"] = json!("v1.3.0");
    let started = host
        .op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.3.0", "confirm_runs_as_user": true, "agreed": agreed}))
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(
        (&job["phase"]["state"], &job["status"]),
        (
            &json!("failed"),
            &json!("This release has no package MyGS can install.")
        ),
        "{job}"
    );
    assert_eq!(installed_version(&host).await, "1.0.0");
    let after = host
        .op(json!({"type": "extensions.releases", "id": "testemu", "refresh": true}))
        .await;
    assert!(after.get("update").is_none(), "{after}");
    assert_eq!(after["releases"][0]["installable"], false, "{after}");
    host.shutdown().await.unwrap();
}

/// Release-list requests wait while `hold` is set (a slow check holding the install lock).
struct HeldFetch {
    inner: DirFetch,
    hold: std::sync::Arc<std::sync::atomic::AtomicBool>,
    waiting: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl mygs_extension::install::Fetch for HeldFetch {
    fn bytes(&self, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        use std::sync::atomic::Ordering::SeqCst;
        if url.contains("/releases?") {
            while self.hold.load(SeqCst) {
                self.waiting.store(true, SeqCst);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        self.inner.bytes(url, limit)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> anyhow::Result<()> {
        self.inner.file(url, dest, limit)
    }
}

/// A cancel pressed while the job waits for a running check is honoured: the kept previous
/// version is not switched to.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_while_waiting_stops_the_switch_back() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    };
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    publish_release(&f.base, "testemu", "1.1.0", &"c".repeat(40), false);
    let (hold, waiting) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let installer = host_daemon::extensions::InstallerConfig {
        fetch: Arc::new(HeldFetch {
            inner: DirFetch(gh),
            hold: hold.clone(),
            waiting: waiting.clone(),
        }),
        ..fixture_installer_config(PathBuf::new())
    };
    let mut host = sockets_up(start_full(f, false, None, None, timing(), installer)).await;
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let started = host
        .agreed_op(json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.1.0", "confirm_runs_as_user": true}))
        .await;
    finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(installed_version(&host).await, "1.1.0");

    let mut back = json!({"type": "extensions.install_release", "id": "testemu", "tag": "v1.0.0", "confirm_runs_as_user": true});
    back["agreed"] = host.agree(&back).await;
    hold.store(true, SeqCst);
    let check = {
        let control = host.control();
        tokio::spawn(async move {
            wire::call(&control, &json!({"type": "extensions.check_updates"})).await
        })
    };
    wait_for("the check never started", || waiting.load(SeqCst)).await;
    let back = host.op(back).await;
    let id = back["job_id"].as_str().unwrap().to_owned();
    let cancel = {
        let control = host.control();
        let id = id.clone();
        tokio::spawn(async move {
            wire::call(&control, &json!({"type": "jobs.cancel", "id": id})).await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    hold.store(false, SeqCst);
    let _ = check.await;
    let _ = cancel.await;
    let job = finished_job(&host, &id).await;
    assert_eq!(job["phase"]["state"], "cancelled", "{job}");
    assert_eq!(installed_version(&host).await, "1.1.0");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn generated_changed_survives_launch_ipc() {
    let fixture = fixture();
    put(&fixture.data, "mode", b"generated-launch");
    let program = fixture.data.join("generated/fixture");
    put(&fixture.data, "generated/fixture", b"fixture bytes");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let digest = sha256_hex("fixture bytes");
    put(
        fixture.data.parent().unwrap(),
        ".generated.json",
        json!({"version": 1, "files": {"fixture": digest}})
            .to_string()
            .as_bytes(),
    );
    // These bytes cannot be executed even if a regression reaches the spawn path.
    fs::write(&program, b"changed fixture bytes").unwrap();

    let mut host = sockets_up(start_on(fixture, false, None, None)).await;
    let game = ext_id("a");
    let reply = host
        .op(json!({"type": "start-local-game", "game": game}))
        .await;
    let status = host.op(json!({"type": "status"})).await;
    let (code, _, body) = host
        .api_call(json!({
            "method": "POST", "path": "/mygs/internal/resolve-launch", "body": {"game": game},
            "client": {"id": PHONE, "name": "Phone"},
        }))
        .await;
    host.shutdown().await.unwrap();

    const MESSAGE: &str = "Game files a job built have changed; build them again.";
    assert_eq!(
        reply,
        json!({"ok": false, "message": MESSAGE, "error": {
            "category": "integrity", "code": "generated-changed", "message": MESSAGE,
        }})
    );
    assert_eq!(status["local_game_error_code"], "generated-changed");
    assert_eq!(status["local_game_error_category"], "integrity");
    assert_eq!(status["local_game_spawned"], false);
    let local_error = status["local_game_error"].as_str().unwrap();
    assert!(!local_error.contains(program.to_str().unwrap()) && !local_error.contains(&digest));
    assert_eq!(code, 409);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"error": "generated-changed", "message": MESSAGE})
    );
}

fn game_job(game: &str) -> Value {
    json!({"type": "page.job", "game": game, "item": "cheats.build"})
}

async fn start_game_job(host: &Host, game: &str) -> String {
    let reply = host.op(game_job(game)).await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply["job"]["id"].as_str().unwrap().to_owned()
}

async fn job_in_phase(host: &Host, id: &str, phase: &str, done: Option<u64>) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let list = host.op(json!({"type": "jobs.list"})).await;
        if let Some(job) = list["jobs"].as_array().unwrap().iter().find(|job| {
            job["id"] == id
                && job["phase"]["state"] == phase
                && done.is_none_or(|done| job["progress"]["done"] == done)
        }) {
            return job.clone();
        }
        assert!(
            Instant::now() < deadline,
            "{id} never reached {phase}: {list}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn fixture_runtime(host: &Host, game: &str) -> RuntimeContext {
    let resolved = launch_resolver::resolve_with_target(&host.api(), &phone(), game, None)
        .await
        .unwrap();
    let integration = mygs_host::IntegrationConfig {
        api_socket: host.api(),
        management_socket: host.runtime.join("unused.sock"),
        local_game_lock: host.runtime.join("kytyps5/emulator.lock"),
    };
    RuntimeContext::new(&integration, phone(), &resolved).unwrap()
}

/// A protocol 3 adapter gets the host's device facts in `job.plan` params; the protocol 2
/// job above gets `params: {}` though the daemon always knows its device.
#[tokio::test]
async fn protocol_3_page_job_params_carry_the_device_facts() {
    let f = jobs_fixture();
    let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("protocol = 2", "protocol = 3")).unwrap();
    fs::write(f.data.join("protocol"), "3").unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    start_game_job(&host, &ext_id("a")).await;
    let plans = job_plans(&host.f);
    let device = plans.last().unwrap()["params"]["device"]
        .as_object()
        .unwrap();
    for key in ["gpu_vendor", "cpu_level", "os", "screen"] {
        assert!(device.contains_key(key), "{device:?}");
    }
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn page_job_uses_adapter_id_and_deduplicates_before_planning_again() {
    let mut host = sockets_up(start_on(jobs_fixture(), false, None, None)).await;
    let game = ext_id("a");
    let (a, b) = tokio::join!(host.op(game_job(&game)), host.op(game_job(&game)));
    let (accepted, refused) = if a["ok"] == true { (a, b) } else { (b, a) };
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert_eq!(refused["error"]["code"], "job-active");
    let id = accepted["job"]["id"].as_str().unwrap();
    let job = job_in_phase(&host, id, "running", Some(12)).await;
    assert_eq!(job["game_id"], "a");
    assert_eq!(job["extension"]["game"], game);
    assert_eq!(job["payload"]["plan"]["cwd"], json!(host.f.data));
    let argv = job["payload"]["plan"]["argv"].as_array().unwrap();
    assert_eq!(
        argv[1..],
        [json!("--job-fixture"), json!("wait"), json!("a")]
    );
    assert!(argv[0].as_str().unwrap().ends_with("/bin/adapter"));
    assert_eq!(
        job_plans(&host.f),
        [json!({"job":"cheats.build","game":"a","params":{},"cleanup":false,"resume":null})]
    );
    assert_eq!(
        fs::read_to_string(host.f.data.join("worker-starts")).unwrap(),
        format!("{id}\n")
    );
    let run = host
        .op(json!({"type":"page.run","game":game,"item":"cheats.build"}))
        .await;
    assert_eq!(run["error"]["code"], "item-unknown");
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn extension_cancel_waits_then_cleans_up_once_only_when_requested() {
    let f = jobs_fixture();
    job_config(&f, json!({"worker":"teardown","cleanup":true}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let game = ext_id("a");
    let id = start_game_job(&host, &game).await;
    job_in_phase(&host, &id, "running", Some(12)).await;
    let cancel = json!({"type":"jobs.cancel","id":id,"keepData":false});
    let pair = async { tokio::join!(host.op(cancel.clone()), host.op(cancel)) };
    let barrier = async {
        wait_for("job worker at teardown", || {
            host.f.data.join("worker-stopping").exists()
        })
        .await;
        assert!(!host.f.data.join("cleanups").exists());
        put(&host.f.data, "worker-release", b"");
    };
    let ((first, second), ()) = tokio::join!(pair, barrier);
    assert!(first["ok"] == true || second["ok"] == true);
    assert_eq!(
        fs::read_to_string(host.f.data.join("cleanups")).unwrap(),
        format!("{id} false\n")
    );
    let job = job_in_phase(&host, &id, "cancelled", Some(12)).await;
    assert!(job["last_error"].is_null());
    assert_eq!(job_plans(&host.f)[1]["cleanup"], true);

    job_config(&host.f, json!({"cleanup":true}));
    let kept = start_game_job(&host, &game).await;
    job_in_phase(&host, &kept, "running", Some(12)).await;
    assert_eq!(
        host.op(json!({"type":"jobs.cancel","id":kept})).await["ok"],
        true
    );
    assert_eq!(job_plans(&host.f).len(), 3);
    let clear = json!({"type":"jobs.clear","id":kept,"deleteData":true});
    let (first, second) = tokio::join!(host.op(clear.clone()), host.op(clear));
    assert!(first["ok"] == true || second["ok"] == true);
    assert_eq!(job_plans(&host.f).len(), 4);
    let cleanups = fs::read_to_string(host.f.data.join("cleanups")).unwrap();
    assert_eq!(
        cleanups
            .lines()
            .filter(|line| line.starts_with(&kept))
            .count(),
        1
    );
    for cleanup_worker in ["fail", "timeout"] {
        job_config(
            &host.f,
            json!({"cleanup":true,"cleanup_worker":cleanup_worker}),
        );
        let failed_cleanup = start_game_job(&host, &game).await;
        job_in_phase(&host, &failed_cleanup, "running", Some(12)).await;
        let start = Instant::now();
        let cancel = json!({"type":"jobs.cancel","id":failed_cleanup,"keepData":false});
        let refused = host.op(cancel).await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(refused["error"]["code"], "storage", "{refused}");
        let job = job_in_phase(&host, &failed_cleanup, "cancelled", Some(12)).await;
        assert!(job["last_error"].is_null());
        assert_eq!(job["payload"]["keep_data"], true);
        let pid = fs::read_to_string(host.f.data.join("cleanup-pid")).unwrap();
        assert!(
            !Path::new("/proc").join(pid).exists(),
            "cleanup is still alive"
        );
        if cleanup_worker == "timeout" {
            assert!((Duration::from_secs(55)..Duration::from_secs(72)).contains(&start.elapsed()));
        }
    }
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn extension_resume_replans_with_the_right_checkpoint() {
    let mut host = sockets_up(start_on(jobs_fixture(), false, None, None)).await;
    let game = ext_id("a");
    let first = start_game_job(&host, &game).await;
    job_in_phase(&host, &first, "running", Some(12)).await;
    let pause = host.op(json!({"type":"jobs.pause","id":first})).await;
    assert_eq!(pause["error"]["code"], "unsupported");
    job_in_phase(&host, &first, "running", Some(12)).await;
    assert_eq!(
        host.op(json!({"type":"jobs.cancel","id":first})).await["ok"],
        true
    );

    job_config(&host.f, json!({"resumable":true,"cleanup":true}));
    let reply = host.op(json!({"type":"jobs.resume","id":first})).await;
    let second = reply["id"].as_str().unwrap();
    assert_ne!(first, second);
    assert!(uuid::Uuid::parse_str(second).is_ok());
    job_in_phase(&host, second, "running", Some(12)).await;
    assert!(job_plans(&host.f)[1]["resume"].is_null());
    assert_eq!(
        host.op(json!({"type":"jobs.pause","id":second})).await["ok"],
        true
    );
    let paused = job_in_phase(&host, second, "paused_by_user", Some(12)).await;
    assert_eq!(paused["payload"]["keep_data"], true);
    assert!(!host.f.data.join("cleanups").exists());
    job_config(&host.f, json!({"worker":"complete","resumable":true}));
    assert_eq!(
        host.op(json!({"type":"jobs.resume","id":second})).await["ok"],
        true
    );
    assert_eq!(
        finished_job(&host, second).await["phase"]["state"],
        "completed"
    );
    let plans = job_plans(&host.f);
    assert_eq!(
        plans[2],
        json!({"job":"cheats.build","game":"a","params":{},"cleanup":false,"resume":{"step":1,"done":12,"total":40}})
    );
    job_config(&host.f, json!({"worker":"fail"}));
    let failed = start_game_job(&host, &game).await;
    assert_eq!(
        finished_job(&host, &failed).await["phase"]["state"],
        "failed"
    );
    job_config(&host.f, json!({"worker":"wait","resumable":true}));
    let retry = host.op(json!({"type":"jobs.resume","id":failed})).await;
    let interrupted = retry["id"].as_str().unwrap();
    assert_ne!(failed, interrupted);
    assert!(uuid::Uuid::parse_str(interrupted).is_ok());
    job_in_phase(&host, interrupted, "running", Some(12)).await;
    assert!(job_plans(&host.f)[4]["resume"].is_null());
    host.shutdown().await.unwrap();

    let mut host = sockets_up(start_on(host.f, false, None, None)).await;
    assert_eq!(
        finished_job(&host, interrupted).await["phase"]["state"],
        "failed"
    );
    job_config(&host.f, json!({"worker":"complete","resumable":true}));
    let resumed = host
        .op(json!({"type":"jobs.resume","id":interrupted}))
        .await;
    assert_ne!(resumed["id"], interrupted);
    let resumed = resumed["id"].as_str().unwrap();
    assert_eq!(
        finished_job(&host, resumed).await["phase"]["state"],
        "completed"
    );
    assert_eq!(
        job_plans(&host.f)[5]["resume"],
        json!({"step":1,"done":12,"total":40})
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn extension_worker_completion_publishes_generated_record() {
    let f = jobs_fixture();
    job_config(&f, json!({"worker":"generate","changes_software":true}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let game = ext_id("a");
    let id = start_game_job(&host, &game).await;
    assert_eq!(
        finished_job(&host, &id).await["phase"]["state"],
        "completed"
    );
    let record = host.f.data.parent().unwrap().join(".generated.json");
    let read = || serde_json::from_slice::<Value>(&fs::read(&record).unwrap()).unwrap();
    let made = read();
    assert_eq!(made["files"][&id], sha256_hex("job fixture"));

    job_config(
        &host.f,
        json!({"worker":"generate-wait","changes_software":true,"cleanup":true,"cleanup_worker":"generate"}),
    );
    let cancelled = start_game_job(&host, &game).await;
    wait_for("uncommitted file", || {
        host.f.data.join("generated").join(&cancelled).is_file()
    })
    .await;
    assert_eq!(
        host.op(json!({"type":"jobs.cancel","id":cancelled,"keepData":false}))
            .await["ok"],
        true
    );
    assert!(
        host.f
            .data
            .join("generated")
            .join(format!("cleanup-{cancelled}"))
            .is_file()
    );
    assert_eq!(read(), made);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn extension_job_end_reloads_the_extension_library() {
    let f = jobs_fixture();
    put(&f.data, "games/a.json", br#"{"installed":false}"#);
    job_config(&f, json!({"worker":"install","changes_software":true}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let game = ext_id("a");
    let installed = async |host: &Host| {
        let (code, _, body) = host
            .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
            .await;
        assert_eq!(code, 200);
        let library: Value = serde_json::from_slice(&body).unwrap();
        library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == game)
            .unwrap()["installed"]
            .clone()
    };
    assert_eq!(installed(&host).await, false);
    let id = start_game_job(&host, &game).await;
    assert_eq!(
        finished_job(&host, &id).await["phase"]["state"],
        "completed"
    );
    // The job's end, not a manual reload-library, refreshes what library.list reports.
    let deadline = Instant::now() + Duration::from_secs(10);
    while installed(&host).await != true {
        assert!(
            Instant::now() < deadline,
            "library still lists the game not installed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn extension_job_barrier_refuses_local_and_stream_runtime_starts() {
    let mut host = sockets_up(start_on(jobs_fixture(), false, None, None)).await;
    let game = ext_id("a");
    let runtime = fixture_runtime(&host, &game).await;
    let held = host
        .op(json!({"type":"page.job","extension":"testemu","item":"tools.build"}))
        .await;
    let held = held["job"]["id"].as_str().unwrap();
    job_in_phase(&host, held, "running", Some(12)).await;
    job_config(&host.f, json!({"admission":{"blocks_launch":true}}));
    let blocker = start_game_job(&host, &game).await;
    job_in_phase(&host, &blocker, "queued", None).await;
    let local = host
        .op(json!({"type":"start-local-game","game":game}))
        .await;
    assert_eq!(local["error"]["code"], "job-blocks-launch", "{local}");
    assert!(!host.f.base.join("fixture-launch-attempted").exists());
    let (status, _, bytes) = host
        .api_call(json!({
            "method": "POST",
            "path": "/mygs/internal/session-runtime",
            "body": runtime.runtime_request("starting"),
            "client": {"id": PHONE, "name": "Phone"},
        }))
        .await;
    assert_eq!(status, 409);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "job-blocks-launch");
    // A same-version replacement changes the current marker identity while the job
    // is still queued, even though argv and the version directory have the same paths.
    let extension = host.f.data.parent().unwrap();
    put(extension, ".fixture-current", b"1.0.0");
    fs::rename(
        extension.join(".fixture-current"),
        extension.join(".current"),
    )
    .unwrap();
    assert_eq!(
        host.op(json!({"type":"jobs.cancel","id":held})).await["ok"],
        true
    );
    assert_eq!(
        finished_job(&host, &blocker).await["phase"]["state"],
        "failed"
    );
    assert_eq!(
        fs::read_to_string(host.f.data.join("worker-starts")).unwrap(),
        format!("{held}\n")
    );
    job_config(&host.f, json!({"worker":"complete"}));
    let retried = host.op(json!({"type":"jobs.resume","id":blocker})).await;
    let retry_id = retried["id"].as_str().unwrap();
    assert_ne!(retry_id, blocker);
    assert_eq!(
        finished_job(&host, retry_id).await["phase"]["state"],
        "completed"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn extension_pause_finishes_before_stream_runtime_returns_starting() {
    let f = jobs_fixture();
    job_config(
        &f,
        json!({"worker":"teardown","admission":{"pauses_while_playing":true}}),
    );
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let game = ext_id("a");
    let runtime = fixture_runtime(&host, &game).await;
    let id = start_game_job(&host, &game).await;
    job_in_phase(&host, &id, "running", Some(12)).await;
    let mut starting = std::pin::pin!(runtime.prepare());
    tokio::select! {
        result = &mut starting => panic!("starting returned before teardown: {result:?}"),
        () = wait_for("pause signalled", || host.f.data.join("worker-stopping").exists()) => {}
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut starting)
            .await
            .is_err()
    );
    put(&host.f.data, "worker-release", b"");
    starting.await.unwrap();
    job_in_phase(&host, &id, "paused_while_playing", Some(12)).await;
    // Release the runtime reservation without spawning a game.
    job_config(
        &host.f,
        json!({"worker":"complete","admission":{"pauses_while_playing":true}}),
    );
    runtime.notify("closed").await.unwrap();
    assert_eq!(
        finished_job(&host, &id).await["phase"]["state"],
        "completed"
    );
    assert!(job_plans(&host.f)[1]["resume"].is_null());
    host.shutdown().await.unwrap();
}

async fn paired_job_request(host: &Host, method: &str, path: &str, body: Value) -> (u64, Value) {
    let (status, _, bytes) = host
        .api_call(json!({"method": method, "path": path, "body": body, "client": phone()}))
        .await;
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn jobs_views_filter_by_category_and_kind_without_leaking_payload() {
    let f = jobs_fixture();
    let path = f.base.join("private/install");
    let old = json!({
        "id": "old-install", "kind": "extension-install", "store": "extensions",
        "game_id": null, "title": "Test Emulator", "cover": path,
        "created": 1, "updated": 1, "order": 1, "phase": {"state": "failed"},
        "status": "Raw worker diagnostic", "progress": {
            "done": null, "total": null, "fraction": null,
            "bytes_per_second": null, "eta_seconds": null
        }, "last_error": "internal",
        "history": [[1, "Queued"], [2, "Raw worker diagnostic"]],
        "payload": {"folder": path}
    });
    mygs_host::operations::jobs::persist(
        &mygs_library::layout::data(&f.inputs.data_home).join("jobs/old-install.json"),
        &old,
    )
    .unwrap();
    job_config(&f, json!({"admission":{"runs_while_playing":true}}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let game = start_game_job(&host, &ext_id("a")).await;
    let background = host
        .op(json!({"type":"page.job","extension":"testemu","item":"tools.build"}))
        .await;
    let background = background["job"]["id"].as_str().unwrap();
    job_config(
        &host.f,
        json!({"admission":{"runs_while_playing":true,"counts_against_downloads":true}}),
    );
    let download = start_game_job(&host, PS5).await;
    for id in [&game, background, &download] {
        job_in_phase(&host, id, "running", Some(12)).await;
    }

    let filters = json!({"kinds":["extension"],"categories":["downloads"]});
    let local = host
        .op(json!({"type":"jobs.list","kinds":filters["kinds"],"categories":filters["categories"]}))
        .await;
    let local_jobs = local["jobs"].as_array().unwrap();
    assert_eq!(local_jobs.len(), 1);
    assert_eq!(local_jobs[0]["id"], download);
    assert_eq!(local_jobs[0]["category"], "downloads");
    assert_eq!(local_jobs[0]["payload"]["plan"]["cwd"], json!(host.f.data));
    assert_eq!(
        local["summary"],
        json!({"bytes_per_second":0,"active":1,"free_space":null})
    );
    let legacy = host
        .op(json!({"type":"jobs.list","kinds":["extension-install"]}))
        .await;
    let mut old = old;
    old["category"] = json!("downloads");
    assert_eq!(legacy["jobs"], json!([old]));

    let categories = json!({"categories":["game","background","downloads"]});
    {
        let (status, reply) =
            paired_job_request(&host, "GET", "/mygs/v1/jobs", categories.clone()).await;
        assert_eq!(status, 200);
        let rows = reply["jobs"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        for (id, category) in [
            (&*game, "game"),
            (background, "background"),
            (&*download, "downloads"),
            ("old-install", "downloads"),
        ] {
            let row = rows.iter().find(|row| row["id"] == id).unwrap();
            assert_eq!(row["category"], category);
            assert!(row.get("payload").is_none());
        }
        let text = reply.to_string();
        assert!(!text.contains(host.f.base.to_str().unwrap()));
        assert!(!text.contains("Raw worker diagnostic"));
        let legacy = rows.iter().find(|row| row["id"] == "old-install").unwrap();
        assert!(legacy["cover"].is_null());
        assert_eq!(legacy["history"], json!([[1, "Queued"]]));
        let row = rows.iter().find(|row| row["id"] == game).unwrap();
        assert_eq!(row["stage"]["word"], "Writing");
        assert_eq!(row["stage"]["unit"], "files");
    }
    let (status, reply) = paired_job_request(&host, "GET", "/mygs/v1/jobs", filters).await;
    assert_eq!(status, 200);
    assert_eq!(reply["summary"], local["summary"]);
    assert_eq!(reply["jobs"].as_array().unwrap().len(), 1);
    let (status, reply) = paired_job_request(
        &host,
        "GET",
        "/mygs/v1/jobs",
        json!({"categories":["game"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(reply["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(reply["jobs"][0]["id"], game);
    assert_eq!(reply["summary"]["active"], 1);
    for body in [
        json!({"categories":["unknown"]}),
        json!({"categories":"game"}),
        json!({"categories":null}),
        json!({"categories":[1]}),
        json!({"categories":vec!["game";17]}),
        json!({"names":["extension"]}),
        json!([]),
    ] {
        assert_eq!(
            paired_job_request(&host, "GET", "/mygs/v1/jobs", body).await,
            (400, json!({"error":"bad-body"}))
        );
    }
    assert_eq!(
        paired_job_request(
            &host,
            "GET",
            "/mygs/v1/jobs",
            json!({"categories":["a".repeat(16384)]})
        )
        .await,
        (413, json!({"error":"body-too-large"}))
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn paired_page_job_applies_both_owner_checks() {
    let f = jobs_fixture();
    put(
        &f.data,
        "page.json",
        json!({"sections":[
            {"id":"fixture.jobs","surface":"panel","tab":"source","title":"Jobs","items":[
                {"id":"remote.build","kind":"button","label":"Build","job":true,"remote":true}
            ]}
        ]})
        .to_string()
        .as_bytes(),
    );
    job_config(&f, json!({"changes_software":true}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let game = ext_id("a");
    let route = |item: &str| format!("/mygs/v1/games/{game}/jobs/{item}");
    let start = async |host: &Host, item: &str| {
        paired_job_request(host, "POST", &route(item), Value::Null).await
    };
    let owner_only = (403, json!({"error":"owner-only"}));
    assert_eq!(start(&host, "cheats.build").await, owner_only);
    assert!(job_plans(&host.f).is_empty());
    assert_eq!(start(&host, "remote.build").await, owner_only);
    assert_eq!(job_plans(&host.f).len(), 1);
    assert_eq!(
        host.op(json!({"type":"jobs.list"})).await["jobs"],
        json!([])
    );
    let (status, reply) = start(&host, "unknown.item").await;
    assert_eq!((status, &reply["error"]), (404, &json!("item-unknown")));
    let (status, reply) = paired_job_request(
        &host,
        "POST",
        &format!("/mygs/v1/games/{}/jobs/remote.build", "f".repeat(64)),
        json!({}),
    )
    .await;
    assert_eq!((status, &reply["error"]), (404, &json!("game-unknown")));
    assert_eq!(job_plans(&host.f).len(), 1);
    for body in [json!({"params":{}}), json!([])] {
        assert_eq!(
            paired_job_request(&host, "POST", &route("remote.build"), body).await,
            (400, json!({"error":"bad-body"}))
        );
    }
    for invalid in [
        "/mygs/v1/games/short/jobs/remote.build".to_owned(),
        route("Invalid"),
        route(".invalid"),
    ] {
        assert_eq!(
            paired_job_request(&host, "POST", &invalid, Value::Null)
                .await
                .0,
            404
        );
    }

    job_config(&host.f, json!({"fail_plan":true}));
    assert_eq!(
        start(&host, "remote.build").await,
        (502, json!({"error":"action-failed"}))
    );
    assert_eq!(job_plans(&host.f).len(), 2);
    assert_eq!(
        host.op(json!({"type":"jobs.list"})).await["jobs"],
        json!([])
    );

    job_config(&host.f, json!({}));
    let (status, reply) =
        paired_job_request(&host, "POST", &route("remote.build"), json!({})).await;
    assert_eq!(status, 200, "{reply}");
    let id = reply["job"]["id"].as_str().unwrap();
    assert!(mygs_host::feature::is_uuid(id));
    assert_eq!(job_in_phase(&host, id, "running", Some(12)).await["id"], id);
    assert_eq!(reply.as_object().unwrap().len(), 2);
    let page = reply["page"].to_string();
    assert!(!page.contains(host.f.base.to_str().unwrap()));
    assert!(!page.contains("ROM folder"));
    assert!(!page.contains("folder"));
    assert_eq!(
        start(&host, "remote.build").await,
        (409, json!({"error":"job-active"}))
    );
    assert_eq!(job_plans(&host.f).len(), 3);
    assert_eq!(
        host.op(json!({"type":"jobs.cancel","id":id})).await["ok"],
        true
    );
    assert_eq!(
        host.op(json!({"type":"extensions.set_enabled","id":"testemu","enabled":false}))
            .await["ok"],
        true
    );
    let (status, reply) = start(&host, "remote.build").await;
    assert_eq!(
        (status, &reply["error"]),
        (409, &json!("extension-disabled"))
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn paired_legacy_resume_cannot_retry_an_owner_only_job() {
    let f = jobs_fixture();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let id = start_game_job(&host, &ext_id("a")).await;
    job_in_phase(&host, &id, "running", Some(12)).await;
    // The owner started it, so a paired device's list says no and so does the host.
    let (_, listed) = paired_job_request(&host, "GET", "/mygs/v1/jobs", json!({})).await;
    assert_eq!(listed["jobs"][0]["may"]["resume"], false, "{listed}");
    assert_eq!(
        paired_job_request(&host, "POST", "/mygs/v1/jobs/resume", json!({"id": id})).await,
        (403, json!({"error":"owner-only"}))
    );
    assert_eq!(
        host.op(json!({"type":"jobs.cancel","id":id})).await["ok"],
        true
    );
    job_in_phase(&host, &id, "cancelled", None).await;
    let plans = job_plans(&host.f).len();
    assert_eq!(
        paired_job_request(&host, "POST", "/mygs/v1/jobs/resume", json!({"id": id})).await,
        (403, json!({"error":"owner-only"}))
    );
    assert_eq!(job_plans(&host.f).len(), plans);
    let reply = host.op(json!({"type":"jobs.resume","id":id})).await;
    assert_eq!(reply["ok"], true, "{reply}");
    host.shutdown().await.unwrap();
}

/// Ended jobs over the paired route with installing from other devices off: each row's `may`
/// and the host's answer to a resume. Nothing is started.
#[tokio::test]
async fn a_paired_resume_of_an_ended_job_follows_its_kind_and_the_install_switch() {
    let f = jobs_fixture();
    let off = "remote-install-off";
    let table = [
        ("download", "failed", true, off),
        ("update", "cancelled", true, off),
        ("extension-install", "failed", false, "owner-only"),
        ("tool_install", "failed", false, "owner-only"),
        ("import", "cancelled", false, "owner-only"),
        ("move", "cancelled", false, "owner-only"),
        ("verify", "failed", false, "owner-only"),
        ("repair", "failed", false, "owner-only"),
        ("uninstall", "failed", false, "owner-only"),
        ("cloud_upload", "cancelled", false, "owner-only"),
    ];
    let jobs = mygs_library::layout::data(&f.inputs.data_home).join("jobs");
    for (order, (kind, state, _, _)) in table.iter().enumerate() {
        let id = format!("old-{kind}");
        let job = json!({"id": id, "kind": kind, "store": "steam", "game_id": null,
            "title": null, "cover": null, "created": 1, "updated": 1, "order": order,
            "phase": {"state": state}, "status": "", "progress": {"done": null, "total": null,
                "fraction": null, "bytes_per_second": null, "eta_seconds": null},
            "last_error": null, "history": [], "payload": {}});
        mygs_host::operations::jobs::persist(&jobs.join(format!("{id}.json")), &job).unwrap();
    }
    let prefs = "[host]\nremote_install=false\n".to_owned();
    let mut host = sockets_up(start_on(f, false, Some(prefs), None)).await;
    let (_, listed) = paired_job_request(&host, "GET", "/mygs/v1/jobs", json!({})).await;
    let rows = listed["jobs"].as_array().unwrap();
    assert_eq!(rows.len(), table.len(), "{listed}");
    for (kind, _, resume, code) in table {
        let row = rows.iter().find(|row| row["kind"] == kind).unwrap();
        assert_eq!(
            row["may"],
            json!({"resume": resume, "pause": false}),
            "{kind}"
        );
        let body = json!({"id": row["id"]});
        let (status, reply) = paired_job_request(&host, "POST", "/mygs/v1/jobs/resume", body).await;
        assert_eq!((status, &reply["error"]), (403, &json!(code)), "{kind}");
    }
    let (_, after) = paired_job_request(&host, "GET", "/mygs/v1/jobs", json!({})).await;
    assert_eq!(after["jobs"], listed["jobs"]);
    host.shutdown().await.unwrap();
}

/// The update that a repair replaced offers Retry while the repair is unfinished: neither the
/// owner nor a paired device gets a second job in the game's folder.
#[tokio::test]
async fn a_replaced_update_is_not_retried_beside_its_repair() {
    let f = jobs_fixture();
    let jobs = mygs_library::layout::data(&f.inputs.data_home).join("jobs");
    for (order, (kind, state)) in [("update", "cancelled"), ("repair", "paused_by_user")]
        .into_iter()
        .enumerate()
    {
        let id = format!("old-{kind}");
        let job = json!({"id": id, "kind": kind, "store": "gog", "game_id": "gog:1",
            "title": null, "cover": null, "created": 1, "updated": 1, "order": order,
            "phase": {"state": state}, "status": "", "progress": {"done": null, "total": null,
                "fraction": null, "bytes_per_second": null, "eta_seconds": null},
            "last_error": null, "history": [], "payload": {}});
        mygs_host::operations::jobs::persist(&jobs.join(format!("{id}.json")), &job).unwrap();
    }
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let busy = "This game already has an active download operation";
    let owner = host
        .op(json!({"type": "jobs.resume", "id": "old-update"}))
        .await;
    assert!(owner.to_string().contains(busy), "{owner}");
    let body = json!({"id": "old-update"});
    let (status, reply) = paired_job_request(&host, "POST", "/mygs/v1/jobs/resume", body).await;
    assert_eq!(
        (status, &reply["error"]),
        (409, &json!("job-refused")),
        "{reply}"
    );
    let list = host.op(json!({"type": "jobs.list"})).await;
    assert_eq!(list["jobs"].as_array().unwrap().len(), 2, "{list}");
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn paired_cancel_checks_uuid_and_defaults_to_discard() {
    let f = jobs_fixture();
    job_config(&f, json!({"cleanup":true}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let route = |id: &str| format!("/mygs/v1/jobs/{id}/cancel");
    let cancel = async |host: &Host, id: &str, body| {
        paired_job_request(host, "POST", &route(id), body).await
    };
    assert_eq!(
        cancel(&host, "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f", Value::Null).await,
        (404, json!({"error":"job-unknown"}))
    );
    for id in ["missing", "0B9C2F8E-2D5C-4A43-9D0E-6F1B2C3D4E5F"] {
        assert_eq!(cancel(&host, id, Value::Null).await.0, 404);
    }
    let game = ext_id("a");
    let kept = start_game_job(&host, &game).await;
    job_in_phase(&host, &kept, "running", Some(12)).await;
    for body in [
        json!({"keepData":"yes"}),
        json!({"keepData":null}),
        json!({"extra":true}),
        json!([]),
    ] {
        assert_eq!(
            cancel(&host, &kept, body).await,
            (400, json!({"error":"bad-body"}))
        );
    }
    assert_eq!(
        cancel(&host, &kept, json!({"keepData":true})).await,
        (200, json!({"ok":true}))
    );
    assert_eq!(
        job_in_phase(&host, &kept, "cancelled", Some(12)).await["payload"]["keep_data"],
        true
    );
    assert!(!host.f.data.join("cleanups").exists());

    let legacy = start_game_job(&host, &game).await;
    job_in_phase(&host, &legacy, "running", Some(12)).await;
    assert_eq!(
        paired_job_request(&host, "POST", "/mygs/v1/jobs/cancel", json!({"id":legacy})).await,
        (200, json!({"ok":true}))
    );
    assert_eq!(
        job_in_phase(&host, &legacy, "cancelled", Some(12)).await["payload"]["keep_data"],
        true
    );
    assert!(!host.f.data.join("cleanups").exists());

    let discarded = start_game_job(&host, &game).await;
    job_in_phase(&host, &discarded, "running", Some(12)).await;
    assert_eq!(
        cancel(&host, &discarded, Value::Null).await,
        (200, json!({"ok":true}))
    );
    assert_eq!(
        job_in_phase(&host, &discarded, "cancelled", Some(12)).await["payload"]["keep_data"],
        false
    );
    assert_eq!(
        fs::read_to_string(host.f.data.join("cleanups")).unwrap(),
        format!("{discarded} false\n")
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn controller_layouts_owner_and_paired_routes_share_the_game_state() {
    let mut host = ready_host().await;
    let paired =
        Members::new(&host.native()).add("Layout editor", mygs_host::feature::DeviceKind::Computer);
    let stranger = "00000000-0000-4000-8000-0000000000ff";
    let game = sha256_hex("steam:620");
    let path = format!("/mygs/v1/games/{game}/controller-layouts");
    let ask = |method: &str, suffix: &str, client: Option<&str>, body: Value| {
        let request = json!({"method": method, "path": format!("{path}{suffix}"),
            "client": client.map(|id| json!({"id":id})), "body": body});
        let host = &host;
        async move {
            let (status, _, body) = host.api_call(request).await;
            (status, serde_json::from_slice::<Value>(&body).unwrap())
        }
    };

    for client in [None, Some(stranger)] {
        let (status, body) = ask("GET", "", client, Value::Null).await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (403, Some("device-not-allowed"))
        );
    }
    let (status, template) = ask("GET", "/keyboard-and-mouse", Some(&paired), Value::Null).await;
    assert_eq!(status, 200);
    let set = host.op(json!({"type":"layouts.set","game":game,"layout_id":"my-keys","layout":template["layout"]})).await;
    assert_eq!(set["layouts"][0]["id"], "my-keys");
    assert_eq!(set["live"], "inactive");
    // The game runs: the new choice goes to the worker with the game's active profiles.
    fs::write(host.profile.join("stub-running"), &game).unwrap();
    let reply = ask(
        "PUT",
        "/active",
        Some(&paired),
        json!({"choice":"playstation","layout_id":"my-keys"}),
    )
    .await;
    assert_eq!(reply.0, 200);
    assert_eq!(reply.1["active"]["playstation"], "my-keys");
    assert_eq!(reply.1["live"], "applied");
    // Compared as typed profiles: an f32 such as a 0.15 dead zone widens differently as JSON.
    let profiles =
        |v: Value| serde_json::from_value::<mygs_host::controller_layouts::Active>(v).unwrap();
    let sent: Vec<(String, mygs_host::controller_layouts::Active)> = host
        .events()
        .iter()
        .filter_map(|e| e.strip_prefix("controller-layouts "))
        .map(|e| {
            let (game, layouts) = e.split_once(' ').unwrap();
            (
                game.to_owned(),
                profiles(serde_json::from_str(layouts).unwrap()),
            )
        })
        .collect();
    assert_eq!(
        sent,
        [
            (game.clone(), profiles(json!({}))),
            (
                game.clone(),
                profiles(json!({"playstation": template["layout"]["profile"]}))
            ),
        ]
    );
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    let from_owner = host.op(json!({"type":"layouts.list","game":game})).await;
    assert_eq!(from_owner["active"], reply.1["active"]);
    let (status, _) = ask("DELETE", "/my-keys", Some(&paired), Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(
        ask("GET", "/my-keys", Some(&paired), Value::Null).await.0,
        404
    );
    assert_eq!(
        host.op(json!({"type":"layouts.list","game":game})).await["active"],
        json!({})
    );
    host.shutdown().await.unwrap();
}

/// Paths, sizes and modification times under `root` (never contents), symlinks not followed.
fn tree_snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, (u64, i64, i64)> {
    let mut out = std::collections::BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            }
            out.insert(entry.path(), (meta.len(), meta.mtime(), meta.mtime_nsec()));
        }
    }
    out
}

/// Set in the child copy of this binary that runs [`owner_paths_scenario`].
const DECOY_OWNER_ENV: &str = "MYGS_TEST_DECOY_OWNER";

/// G1: a full host past its first background ticks (restore watch, tool sweep, native
/// repair, Cloud queue, accounts), with a status, the store list, a reload and a local launch,
/// resolves every home path in the pinned tree and leaves the owner's home untouched.
///
/// The scenario runs in a child copy of this binary whose HOME, XDG directories and runtime
/// directory are a decoy owner home that nothing else writes. Comparing the decoy is exact:
/// the owner's live host rewriting its own state (environments, the Cloud journal, the core
/// session on a restart) cannot fail it, as it could when the real home was compared, and a
/// test that leaks writes into the decoy, never into the owner's home.
#[tokio::test(flavor = "multi_thread")]
async fn no_owner_paths_touched() {
    if std::env::var_os(DECOY_OWNER_ENV).is_some() {
        return owner_paths_scenario().await;
    }
    let real_home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let toolchain = |name: &str, dir: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .unwrap_or_else(|| real_home.join(dir))
    };
    let scratch = tempfile::Builder::new()
        .prefix("mygs-decoy-owner-")
        .tempdir()
        .unwrap();
    let decoy = scratch.path().join("owner");
    for dir in ["home/.config/mygs", "home/.local/share/mygs", "run"] {
        fs::create_dir_all(decoy.join(dir)).unwrap();
    }
    fs::set_permissions(decoy.join("run"), fs::Permissions::from_mode(0o700)).unwrap();
    let before = tree_snapshot(&decoy);
    let log = scratch.path().join("scenario.log");
    let output = fs::File::create(&log).unwrap();
    let exe = std::env::current_exe().unwrap();
    // strace records every path change of the scenario's process tree, so a leak that finds
    // the real home without HOME is caught too, and the owner's live host never counts.
    let trace = scratch.path().join("writes.trace");
    let tracer = strace();
    let mut command = match &tracer {
        Some(strace) => {
            let mut command = tokio::process::Command::new(strace);
            command
                .args(["-f", "-qq", "-y", "-e", AUDITED_CALLS, "-o"])
                .arg(&trace)
                .arg("--")
                .arg(&exe);
            command
        }
        None => {
            eprintln!(
                "no_owner_paths_touched: strace is not installed, so writes that bypass HOME \
                 are not audited; only the decoy home is checked"
            );
            tokio::process::Command::new(&exe)
        }
    };
    let mut child = command
        .args(["--exact", "no_owner_paths_touched", "--nocapture"])
        .env(DECOY_OWNER_ENV, "1")
        .env_remove(mygs_library::home::PIN_VARIABLE)
        .env("HOME", decoy.join("home"))
        .env("XDG_CONFIG_HOME", decoy.join("home/.config"))
        .env("XDG_DATA_HOME", decoy.join("home/.local/share"))
        .env("XDG_CACHE_HOME", decoy.join("home/.cache"))
        .env("XDG_STATE_HOME", decoy.join("home/.local/state"))
        .env("XDG_RUNTIME_DIR", decoy.join("run"))
        // The fixture adapters build with the owner's toolchain, which stays where it is.
        .env("CARGO_HOME", toolchain("CARGO_HOME", ".cargo"))
        .env("RUSTUP_HOME", toolchain("RUSTUP_HOME", ".rustup"))
        .stdin(std::process::Stdio::null())
        .stdout(output.try_clone().unwrap())
        .stderr(output)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(600), child.wait()).await;
    let tail = || {
        let text = fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(80)..].join("\n")
    };
    match status {
        Ok(Ok(status)) if status.success() => {}
        Ok(status) => panic!("the pinned scenario failed: {status:?}\n{}", tail()),
        Err(_) => panic!("the pinned scenario ran for 10 minutes\n{}", tail()),
    }
    let after = tree_snapshot(&decoy);
    let changed: Vec<_> = after
        .iter()
        .filter(|(path, entry)| before.get(*path) != Some(entry))
        .map(|(path, _)| path)
        .chain(before.keys().filter(|path| !after.contains_key(*path)))
        .collect();
    assert!(
        changed.is_empty(),
        "owner paths changed: {changed:?}\n{}",
        tail()
    );
    if tracer.is_none() {
        return;
    }
    let home = passwd_home();
    // Build output and temporary files are the test's own, wherever they sit.
    let target = exe
        .ancestors()
        .find(|dir| {
            dir.file_name()
                .is_some_and(|n| n == "debug" || n == "release")
        })
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    let allowed: Vec<PathBuf> = [
        Some(std::env::temp_dir()),
        Some(toolchain("CARGO_HOME", ".cargo")),
        Some(toolchain("RUSTUP_HOME", ".rustup")),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../target")),
        std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from),
        target,
    ]
    .into_iter()
    .flatten()
    .flat_map(|dir| [dir.canonicalize().ok(), Some(dir)])
    .flatten()
    .collect();
    let writes = owner_writes(
        &fs::read_to_string(&trace).unwrap(),
        &home,
        &allowed,
        &std::env::current_dir().unwrap(),
    );
    assert!(
        writes.is_empty(),
        "the scenario changed paths under the owner's home {}:\n{}\n{}",
        home.display(),
        writes[..writes.len().min(40)].join("\n"),
        tail()
    );
}

/// The owner's home from the passwd entry: where a leak that ignores HOME (getpwuid, `~` in a
/// shell, a hard-coded /home path) would write.
fn passwd_home() -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; 16 * 1024];
    // SAFETY: zeroed is a valid passwd; getpwuid_r fills it with pointers into `buf`.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    // SAFETY: every pointer is valid for the call and `buf.len()` is its size.
    let rc = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut found,
        )
    };
    assert!(rc == 0 && !found.is_null(), "no passwd entry for this user");
    // SAFETY: on success pw_dir points to a NUL-terminated string inside `buf`.
    let dir = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes()))
}

/// `strace` from PATH, if installed.
fn strace() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join("strace"))
        .find(|path| path.is_file())
}

/// System calls that create, change or remove a path.
const AUDITED_CALLS: &str = "trace=open,openat,?openat2,creat,mkdir,mkdirat,mknod,mknodat,\
rename,renameat,renameat2,unlink,unlinkat,rmdir,link,linkat,symlink,symlinkat,truncate,\
utimensat,utimes,chmod,fchmodat,?fchmodat2,chown,lchown,fchownat,setxattr,lsetxattr";

/// The lines of an `strace -f -y` log that change a path under `home` outside `allowed`:
/// every write by the scenario's process tree, whatever way it found the path. Relative paths
/// resolve against the descriptor strace decoded or `cwd`.
fn owner_writes(trace: &str, home: &Path, allowed: &[PathBuf], cwd: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for line in trace.lines() {
        let Some(call) = line
            .split_whitespace()
            .nth(1)
            .and_then(|rest| rest.split('(').next())
        else {
            continue;
        };
        let is_open = call.starts_with("open");
        if is_open
            && !["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC"]
                .iter()
                .any(|flag| line.contains(flag))
        {
            continue;
        }
        // A descriptor strace decoded as `3</dir>` is the base of the next relative path.
        let mut base = cwd.to_path_buf();
        let mut paths = Vec::new();
        let mut rest = line;
        while let Some(at) = rest.find(['"', '<']) {
            let (open, close) = if rest[at..].starts_with('"') {
                ('"', '"')
            } else {
                ('<', '>')
            };
            let tail = &rest[at + 1..];
            let Some(end) = tail.find(close) else { break };
            let text = &tail[..end];
            if open == '<' {
                if text.starts_with('/') {
                    base = PathBuf::from(text);
                }
            } else {
                paths.push(if text.starts_with('/') {
                    PathBuf::from(text)
                } else {
                    base.join(text)
                });
            }
            rest = &tail[end + 1..];
        }
        if paths
            .iter()
            .any(|path| path.starts_with(home) && !allowed.iter().any(|dir| path.starts_with(dir)))
        {
            out.push(line.to_owned());
        }
    }
    out
}

#[test]
fn owner_writes_finds_every_change_under_the_home() {
    let home = Path::new("/home/o");
    let allowed = [PathBuf::from("/home/o/.cargo")];
    let trace = r#"10 openat(AT_FDCWD</w>, "/home/o/.config/mygs/a", O_RDONLY|O_CLOEXEC) = 3</home/o/.config/mygs/a>
11 openat(AT_FDCWD</w>, "/home/o/.config/mygs/b", O_WRONLY|O_CREAT|O_TRUNC|O_CLOEXEC, 0600) = 3
12 mkdirat(5</home/o/.local/share>, "mygs", 0700) = 0
13 renameat2(AT_FDCWD</w>, "/tmp/x", AT_FDCWD</w>, "/home/o/.config/mygs/c", RENAME_NOREPLACE <unfinished ...>
14 unlink("rel") = 0
15 openat(AT_FDCWD</w>, "/home/o/.cargo/registry/x", O_WRONLY|O_CREAT, 0644) = 4
16 mkdir("/tmp/p/home/.config", 0700) = 0"#;
    let found = owner_writes(trace, home, &allowed, Path::new("/home/o/repo"));
    let pids: Vec<&str> = found.iter().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(pids, ["11", "12", "13", "14"]);
}

/// The pinned host of [`no_owner_paths_touched`], run in its child with the decoy home.
async fn owner_paths_scenario() {
    let pinned = hermetic_home();
    let mut host = sockets_up(start(true, Some(prefs_with_port(free_udp_port())))).await;
    let home = mygs_library::home::get();
    assert!(mygs_library::home::pinned());
    assert_eq!(home.home.as_deref(), Some(pinned.join("home").as_path()));
    assert_eq!(
        home.config.as_deref(),
        Some(pinned.join("home/.config").as_path())
    );
    assert_eq!(
        home.data.as_deref(),
        Some(pinned.join("home/.local/share").as_path())
    );
    assert_eq!(home.runtime.as_deref(), Some(pinned.join("run").as_path()));
    // A host built from the environment of a pinned process has no network.
    assert!(
        !Options::from_env(Some(pinned.join("profile")))
            .unwrap()
            .network
    );
    // The owner's Steam client is never found, so never started.
    assert!(mygs_store_steam::policy::installed_command().is_none());
    assert!(!mygs_store_steam::client::running());
    host.op(json!({"type": "status"})).await;
    host.op(json!({"type": "store.list"})).await;
    host.op(json!({"type": "reload-library", "wait": true}))
        .await;
    let doom = rom_hash(b"local:doom");
    assert_eq!(
        host.op(json!({"type": "start-local-game", "game": doom}))
            .await["ok"],
        true
    );
    // The fixture game ends at once; 20 s ran out under a loaded full run, so the bound only
    // catches a launch that never ends.
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let status = host.op(json!({"type": "status"})).await;
        if status["local_game_running"] != true {
            break;
        }
        assert!(Instant::now() < deadline, "doom never ended: {status}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(6)).await;
    host.shutdown().await.unwrap();
    // The launcher child resolved its progress store in the pinned tree...
    let progress = mygs_library::layout::config(&pinned.join("home/.config")).join("progress");
    assert!(
        tree_snapshot(&progress)
            .keys()
            .any(|path| path.ends_with(format!("{}.json", sha256_hex("local:doom")))),
        "the local launch did not record progress in the pinned home"
    );
    // ...while the host used its own roots: native repair locks the fixture's Steam state.
    assert!(
        !pinned
            .join("home/.config/mygs/steam/runtime-setup-owner.lock")
            .exists()
    );
}

/// A host whose fake GitHub `o/r` publishes `published`, with an accepted source `src1` that
/// lists `o/r` as `newemu`.
async fn store_host(published: &str) -> Host {
    let f = fixture();
    let gh = publish_extension(&f.base, published, "0.1.0");
    let data = mygs_library::layout::data(&f.inputs.data_home);
    fs::create_dir_all(&data).unwrap();
    let entry = json!({"id": "newemu", "kind": "emulator", "repository": "https://github.com/o/r",
        "host": "github.com", "owner": "o", "repo": "r", "name": "New", "publisher": "Pub",
        "updated": "2026-12-21", "description": null, "tags": [], "icon": null, "logo": null});
    let source = json!({"id": "src1", "url": "https://src.example/index.json", "key": "k",
        "certified": false, "accepted": true, "name": "Src", "publisher": "Pub",
        "entries": [entry], "refreshed_unix": u64::MAX, "broken": null, "serial": 1,
        "index_sha256": ""});
    let state = json!({"version": 1, "sources": [source], "choices": {}, "installed_from": {}});
    fs::write(data.join("extension-sources.json"), state.to_string()).unwrap();
    let installer = fixture_installer_config(gh);
    sockets_up(start_full(f, false, None, None, timing(), installer)).await
}

fn store_install() -> Value {
    json!({"type": "extensions.install", "url": "https://github.com/o/r", "commit": SHA,
        "confirm_runs_as_user": true, "store": {"source": "src1", "repository": "github.com/o/r"}})
}

async fn store_source_of(host: &Host, id: &str) -> Value {
    let list = host.op(json!({"type": "extensions.list"})).await;
    let item = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id);
    item.expect("listed")["store_source"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_install_records_its_source() {
    let mut host = store_host("newemu").await;
    let installed = host.agreed_op(store_install()).await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(
        store_source_of(&host, "newemu").await,
        json!({"id": "src1", "name": "Src"})
    );
    assert_eq!(store_source_of(&host, "testemu").await, Value::Null);
    host.shutdown().await.unwrap();
}

/// The reply of `extensions.store.inspect` is what `extensions.install` takes back.
#[tokio::test(flavor = "multi_thread")]
async fn store_inspect_reply_installs_and_records_the_source() {
    let mut host = store_host("newemu").await;
    let inspected = host
        .op(json!({"type": "extensions.store.inspect", "repository": "github.com/o/r"}))
        .await;
    assert_eq!(inspected["ok"], true, "{inspected}");
    assert_eq!(inspected["url"], json!("https://github.com/o/r"));
    assert_eq!(inspected["summary"]["commit"], json!(SHA));
    assert_eq!(
        inspected["store"],
        json!({"source": "src1", "repository": "github.com/o/r"})
    );
    let installed = host
        .agreed_op(json!({
            "type": "extensions.install",
            "url": inspected["url"],
            "commit": inspected["summary"]["commit"],
            "confirm_runs_as_user": true,
            "store": inspected["store"],
        }))
        .await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(
        store_source_of(&host, "newemu").await,
        json!({"id": "src1", "name": "Src"})
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pasted_install_has_no_source() {
    let mut host = store_host("newemu").await;
    assert_eq!(host.agreed_op(store_install()).await["ok"], true);
    // Removed, then installed again from a pasted URL.
    let removed = host
        .op(json!({"type": "extensions.remove", "id": "newemu"}))
        .await;
    assert_eq!(removed["ok"], true, "{removed}");
    let pasted = host
        .agreed_op(
            json!({"type": "extensions.install", "url": "https://github.com/o/r",
            "commit": SHA, "confirm_runs_as_user": true}),
        )
        .await;
    assert_eq!(pasted["ok"], true, "{pasted}");
    assert_eq!(store_source_of(&host, "newemu").await, Value::Null);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_install_with_a_different_manifest_id_is_refused() {
    let mut host = store_host("other").await;
    let root = host.f.inputs.extensions.clone();
    let before: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let refused = host.agreed_op(store_install()).await;
    assert_eq!(
        (&refused["ok"], &refused["code"]),
        (&json!(false), &json!("store-id-mismatch")),
        "{refused}"
    );
    let after: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(before, after);
    assert!(!root.join("other").exists());
    host.shutdown().await.unwrap();
}

// ---- Recomp reader (Task 9) ----

fn recomp_location(f: &Fixture) -> PathBuf {
    let location = f.base.join("games");
    fs::create_dir_all(&location).unwrap();
    put(
        &mygs_library::layout::data(&f.inputs.data_home),
        "locations.json",
        json!({"version": 2, "entries": [{"path": location, "default": true}]})
            .to_string()
            .as_bytes(),
    );
    location
}

fn recomp_json(name: &str) -> String {
    json!({
        "format": 1,
        "name": name,
        "inputs": [{
            "id": "game",
            "label": "Your game copy",
            "formats": [{"type": "folder"}],
            "check": {"nup_build_id": "e0f3ccfa"}
        }],
        "start": {"program": ["ExampleGame.exe", "ExampleGame"]},
        "prepare": {
            "program": ["ExampleBuilder.exe", "ExampleBuilder"],
            "args": ["--install-dir", "{install}"],
            "done": ["{install}/builds/default/done.json"]
        }
    })
    .to_string()
}

fn zip_tree(root: &Path, out: &Path) {
    let script = r#"
import os, stat, sys, zipfile
root, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for base, dirs, files in os.walk(root):
        dirs.sort()
        files.sort()
        for name in files:
            path = os.path.join(base, name)
            arc = os.path.relpath(path, root).replace(os.sep, "/")
            info = zipfile.ZipInfo(arc)
            info.create_system = 3
            info.external_attr = (stat.S_IMODE(os.stat(path).st_mode) | stat.S_IFREG) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            with open(path, "rb") as f:
                z.writestr(info, f.read())
"#;
    let status = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(root)
        .arg(out)
        .status()
        .unwrap();
    assert!(status.success(), "cannot make the fixture zip");
}

#[allow(clippy::too_many_arguments)]
fn publish_recomp_release(
    base: &Path,
    owner: &str,
    repo: &str,
    sha: &str,
    tag: &str,
    prerelease: bool,
    recomplauncher: &str,
    include_in_archive: bool,
    files: &[(&str, &[u8], u32)],
) -> PathBuf {
    publish_recomp_release_with_archive(
        base,
        owner,
        repo,
        sha,
        tag,
        prerelease,
        recomplauncher,
        recomplauncher,
        include_in_archive,
        files,
    )
}

#[allow(clippy::too_many_arguments)]
fn publish_recomp_release_with_archive(
    base: &Path,
    owner: &str,
    repo: &str,
    sha: &str,
    tag: &str,
    prerelease: bool,
    recomplauncher: &str,
    archive_recomplauncher: &str,
    include_in_archive: bool,
    files: &[(&str, &[u8], u32)],
) -> PathBuf {
    let work = base.join(format!("fx-recomp-{owner}-{repo}"));
    let gh = base.join("recomp-forge");
    let tree = work.join(format!("tree-{tag}"));
    if tree.exists() {
        fs::remove_dir_all(&tree).unwrap();
    }
    fs::create_dir_all(&tree).unwrap();
    put(
        &tree,
        "recomplauncher.json",
        archive_recomplauncher.as_bytes(),
    );
    if !include_in_archive {
        fs::remove_file(tree.join("recomplauncher.json")).unwrap();
    }
    for (name, bytes, mode) in files {
        put(&tree, name, bytes);
        fs::set_permissions(tree.join(name), fs::Permissions::from_mode(*mode)).unwrap();
    }
    let asset = format!("example-{tag}-linux-x64-recomplauncher.zip");
    let zip = work.join(format!("{asset}-{tag}.zip"));
    zip_tree(&tree, &zip);
    let bytes = fs::read(&zip).unwrap();
    let sum: String = sha256_hex_bytes(&bytes);
    let line = format!("{sum}  {asset}\n");
    put(&gh, &format!("dl/{owner}/{repo}/{asset}/_"), &bytes);
    put(
        &gh,
        &format!("dl/{owner}/{repo}/{asset}.sha256/_"),
        line.as_bytes(),
    );
    put(
        &gh,
        &format!("api/repos/{owner}/{repo}/commits/{tag}/_"),
        format!("{{\"sha\":\"{sha}\"}}").as_bytes(),
    );
    for at in [sha, tag] {
        put(
            &gh,
            &format!("raw/{owner}/{repo}/{at}/recomplauncher.json/_"),
            recomplauncher.as_bytes(),
        );
    }
    let release = json!({
        "tag_name": tag,
        "prerelease": prerelease,
        "assets": [
            {
                "name": asset,
                "browser_download_url": format!("fixture://dl/{owner}/{repo}/{asset}"),
                "size": bytes.len(),
            },
            {
                "name": format!("{asset}.sha256"),
                "browser_download_url": format!("fixture://dl/{owner}/{repo}/{asset}.sha256"),
                "size": line.len(),
            }
        ]
    });
    if !prerelease {
        put(
            &gh,
            &format!("api/repos/{owner}/{repo}/releases/latest/_"),
            release.to_string().as_bytes(),
        );
    }
    let list_path = gh.join(format!("api/repos/{owner}/{repo}/releases?per_page=100/_"));
    let mut list: Vec<Value> = fs::read(&list_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    list.retain(|r| r["tag_name"] != tag);
    let minute = list.len();
    let mut entry = release.clone();
    entry["draft"] = json!(false);
    entry["published_at"] = json!(format!("2026-11-01T00:{minute:02}:00Z"));
    entry["html_url"] = json!(format!(
        "https://github.com/{owner}/{repo}/releases/tag/{tag}"
    ));
    put(
        &gh,
        &format!("api/repos/{owner}/{repo}/releases/tags/{tag}/_"),
        entry.to_string().as_bytes(),
    );
    list.insert(0, entry);
    put(
        &gh,
        &format!("api/repos/{owner}/{repo}/releases?per_page=100/_"),
        serde_json::to_string(&list).unwrap().as_bytes(),
    );
    gh
}

async fn recomp_inspect_and_install(host: &Host, url: &str) -> (Value, Value) {
    let inspected = host
        .op(json!({"type": "extensions.inspect", "url": url}))
        .await;
    assert_eq!(inspected["ok"], true, "{inspected}");
    let commit = inspected["summary"]["commit"].clone();
    let installed = host
        .agreed_op(json!({
            "type": "extensions.install",
            "url": url,
            "commit": commit,
            "confirm_runs_as_user": true
        }))
        .await;
    (inspected, installed)
}

fn recomp_game_id(id: &str) -> String {
    sha256_hex(&format!("{id}/{id}"))
}

fn write_nso_folder(dir: &Path, build: [u8; 32]) {
    let exefs = dir.join("exefs");
    fs::create_dir_all(&exefs).unwrap();
    let mut bytes = vec![0u8; 0x100];
    bytes[..4].copy_from_slice(b"NSO0");
    bytes[0x40..0x60].copy_from_slice(&build);
    fs::write(exefs.join("main"), bytes).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_repository_inspects_as_recomp() {
    let f = fixture();
    recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho old\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"b".repeat(40),
        "1.1.0-beta.1",
        true,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho beta\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let inspected = host
        .op(json!({"type": "extensions.inspect", "url": "https://github.com/o/Sample_Recomp"}))
        .await;
    assert_eq!(inspected["ok"], true, "{inspected}");
    let s = &inspected["summary"];
    assert_eq!(s["id"], "sample-recomp", "{s}");
    assert_eq!(s["name"], "Example Recomp", "{s}");
    assert_eq!(s["version"], "1.0.0", "{s}");
    assert_eq!(s["kind"], "recomp", "{s}");
    assert_eq!(s["method"]["kind"], "recomp", "{s}");
    assert_eq!(
        s["method"]["asset"], "example-1.0.0-linux-x64-recomplauncher.zip",
        "{s}"
    );
    assert_eq!(
        s["method"]["sha256"].as_str().map(str::len),
        Some(64),
        "{s}"
    );
    let programs: Vec<&str> = s["method"]["programs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    assert!(programs.contains(&"ExampleGame"), "{programs:?}");
    assert!(programs.contains(&"ExampleBuilder"), "{programs:?}");
    assert!(!programs.contains(&"ExampleGame.exe"), "{programs:?}");
    let channels = inspected["channels"].as_array().unwrap();
    let ids: Vec<&str> = channels.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["stable", "beta"], "{inspected}");
    assert_eq!(channels[0]["newest"]["version"], "1.0.0", "{inspected}");
    assert_eq!(
        channels[1]["newest"]["version"], "1.1.0-beta.1",
        "{inspected}"
    );
    assert_eq!(
        host.op(json!({"type": "extensions.list"})).await["extensions"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "inspect installs nothing"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_installs_into_a_game_location_and_lists_its_game() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(
        installed,
        json!({"ok": true, "id": "sample-recomp", "version": "1.0.0"}),
        "{installed}"
    );
    let install = location.join("Recomps/sample-recomp");
    assert!(install.join("ExampleGame").is_file());
    assert!(install.join("ExampleGame").metadata().unwrap().mode() & 0o111 != 0);
    assert_eq!(
        fs::read(install.join("recomplauncher.json")).unwrap(),
        text.as_bytes()
    );
    let data = location.join("Recomps/sample-recomp.data");
    assert!(data.is_dir());
    assert_eq!(data.metadata().unwrap().mode() & 0o777, 0o700);
    let version = host.f.inputs.extensions.join("sample-recomp/1.0.0");
    let manifest = fs::read_to_string(version.join("myextension.toml")).unwrap();
    assert!(manifest.contains("recomp = true"), "{manifest}");
    assert!(version.join("recomplauncher.json").is_file());
    let state: Value =
        serde_json::from_slice(&fs::read(version.join("reader-state.json")).unwrap()).unwrap();
    let files: Vec<&str> = state["release_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(files.contains(&"ExampleGame"), "{files:?}");
    assert!(files.contains(&"recomplauncher.json"), "{files:?}");

    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    assert_eq!(code, 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    let game = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == recomp_game_id("sample-recomp"))
        .unwrap_or_else(|| panic!("the recomp game is listed: {library}"));
    assert_eq!(game["name"], "Example Recomp", "{game}");
    assert_eq!(game["extension"], "sample-recomp", "{game}");
    let list = host.op(json!({"type": "extensions.list"})).await;
    let entry = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap();
    assert_eq!(entry["status"], "ready", "{entry}");
    assert_eq!(entry["version"], "1.0.0", "{entry}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_installs_under_the_recomps_folder() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let install = location.join("Recomps/sample-recomp");
    let data = location.join("Recomps/sample-recomp.data");
    assert!(install.join("ExampleGame").is_file());
    assert!(install.join(".mygs-recomp").is_file());
    assert!(data.is_dir());
    assert_eq!(data.metadata().unwrap().mode() & 0o777, 0o700);
    assert!(!location.join("sample-recomp").exists());
    assert!(!location.join("sample-recomp.data").exists());
    let version = host.f.inputs.extensions.join("sample-recomp/1.0.0");
    let state: Value =
        serde_json::from_slice(&fs::read(version.join("reader-state.json")).unwrap()).unwrap();
    assert_eq!(
        PathBuf::from(state["install"].as_str().unwrap()),
        fs::canonicalize(&install).unwrap(),
        "{state}"
    );
    assert_eq!(
        PathBuf::from(state["data"].as_str().unwrap()),
        fs::canonicalize(&data).unwrap(),
        "{state}"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hand_made_folder_with_the_same_name_is_untouched() {
    let f = fixture();
    let location = recomp_location(&f);
    let hand_made = location.join("sample-recomp");
    put(&hand_made, "keep.txt", b"mine\n");
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert!(location.join("Recomps/sample-recomp/ExampleGame").is_file());
    assert_eq!(fs::read(hand_made.join("keep.txt")).unwrap(), b"mine\n");
    assert!(!hand_made.join("ExampleGame").exists());
    assert!(!hand_made.join(".mygs-recomp").exists());
    let entries: Vec<_> = fs::read_dir(&hand_made)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["keep.txt"]);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_uses_the_source_folder_set_in_locations() {
    let f = fixture();
    let location = recomp_location(&f);
    let custom = f.base.join("my-recomp");
    let data = f.base.join("my-recomp.data");
    fs::create_dir_all(&custom).unwrap();
    put(
        &mygs_library::layout::data(&f.inputs.data_home),
        "locations.json",
        json!({
            "version": 2,
            "entries": [{"path": location, "default": true}],
            "sources": {"sample-recomp": custom}
        })
        .to_string()
        .as_bytes(),
    );
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert!(custom.join("ExampleGame").is_file());
    assert!(custom.join(".mygs-recomp").is_file());
    assert!(data.is_dir());
    assert!(!location.join("Recomps").exists());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_release_file_must_be_in_the_archive() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        false,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (inspected, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(inspected["ok"], true, "{inspected}");
    assert_eq!(installed["ok"], false, "{installed}");
    assert_eq!(
        installed["error"]["code"], "recomp-file-missing",
        "{installed}"
    );
    assert!(installed["error"]["category"].is_string(), "{installed}");
    assert!(
        !host
            .f
            .inputs
            .extensions
            .join("sample-recomp/.current")
            .exists()
    );
    assert!(!location.join("Recomps/sample-recomp/ExampleGame").exists());
    host.shutdown().await.unwrap();
}

/// The repository's file may be what a release installs with, so it has to be the one the owner
/// was shown, not only the same programs at the same commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_file_the_owner_was_not_shown_is_refused() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let sha = "a".repeat(40);
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &sha,
        "1.0.0",
        false,
        &text,
        true,
        &[("ExampleGame", b"game", 0o755)],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh.clone()),
    ))
    .await;
    let url = "https://github.com/o/Sample_Recomp";
    let mut install =
        json!({"type": "extensions.install", "url": url, "confirm_runs_as_user": true});
    let served = format!("raw/o/Sample_Recomp/{sha}/recomplauncher.json/_");
    let refused = |reply: Value| {
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], "release-changed", "{reply}");
        assert!(!location.join("Recomps/sample-recomp/ExampleGame").exists());
    };
    // Nothing was shown yet.
    refused(host.op(install.clone()).await);
    install["agreed"] = host.agree(&install).await;
    // The forge serves another file for the same commit after the owner confirmed.
    put(&gh, &served, recomp_json("Other Name").as_bytes());
    refused(host.op(install.clone()).await);
    let mut job = install.clone();
    job["type"] = json!("extensions.install_release");
    job["tag"] = json!("1.0.0");
    let started = host.op(job).await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["last_error_code"], "release-changed", "{job}");
    put(&gh, &served, text.as_bytes());
    let installed = host.op(install).await;
    assert_eq!(installed["ok"], true, "{installed}");
    host.shutdown().await.unwrap();
}

/// Every refusal after the download names its code and a one-line reason, in the install reply
/// and in the job.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_recomp_download_keeps_its_code() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[("ExampleGame", b"game", 0o755)],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh.clone()),
    ))
    .await;
    let url = "https://github.com/o/Sample_Recomp";
    let asset = "dl/o/Sample_Recomp/example-1.0.0-linux-x64-recomplauncher.zip";
    let archive = |script: &str| {
        let out = gh.join("changed.zip");
        let status = std::process::Command::new("python3")
            .args(["-c", script])
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success());
        fs::read(out).unwrap()
    };
    let write = "import sys, zipfile\nz = zipfile.ZipFile(sys.argv[1], 'w')\n";
    let good = fs::read(gh.join(asset).join("_")).unwrap();
    let cases = [
        ("release-checksum-mismatch", b"other bytes".to_vec(), false),
        ("release-archive-unsafe", b"not a zip".to_vec(), true),
        (
            "release-archive-unsafe",
            archive(&format!("{write}z.writestr('../out', 'x')\nz.close()")),
            true,
        ),
        (
            "recomp-file-missing",
            archive(&format!("{write}z.writestr('game', 'x')\nz.close()")),
            true,
        ),
        (
            "recomp-file-changed",
            archive(&format!(
                "{write}z.writestr('recomplauncher.json', '{{}}')\nz.close()"
            )),
            true,
        ),
    ];
    for (code, bytes, matching) in cases {
        let sum = sha256_hex_bytes(if matching { &bytes } else { &good });
        put(&gh, &format!("{asset}/_"), &bytes);
        put(
            &gh,
            &format!("{asset}.sha256/_"),
            format!("{sum}  x\n").as_bytes(),
        );
        let (_, reply) = recomp_inspect_and_install(&host, url).await;
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
        assert_eq!(reply["error"]["category"], "integrity", "{reply}");
        let reason = reply["message"].as_str().unwrap();
        assert!(!reason.is_empty() && !reason.contains('\n'), "{reply}");

        let started = host
            .agreed_op(json!({
                "type": "extensions.install_release", "url": url, "tag": "1.0.0",
                "confirm_runs_as_user": true
            }))
            .await;
        assert_eq!(started["ok"], true, "{started}");
        let id = started["job_id"].as_str().unwrap();
        let job = job_in_phase(&host, id, "needs_owner", None).await;
        assert_eq!(job["last_error"], "integrity", "{job}");
        assert_eq!(job["last_error_code"], code, "{job}");
        let reason = job["phase"]["fix"].as_str().unwrap();
        assert!(!reason.is_empty() && !reason.contains('\n'), "{job}");
        host.op(json!({"type": "jobs.cancel", "id": id})).await;
        assert!(!location.join("Recomps/sample-recomp").exists());
    }
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_id_is_refused() {
    let f = fixture();
    recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let files: &[(&str, &[u8], u32)] = &[("ExampleGame", b"#!/bin/sh\n", 0o755)];
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        files,
    );
    publish_recomp_release(
        &f.base,
        "other",
        "Sample_Recomp",
        &"b".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        files,
    );
    publish_recomp_release(
        &f.base,
        "o",
        "steam",
        &"c".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        files,
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let again = host
        .op(json!({"type": "extensions.inspect", "url": "https://github.com/o/Sample_Recomp"}))
        .await;
    assert_eq!(again["ok"], true, "{again}");
    assert_eq!(again["summary"]["installed_version"], "1.0.0", "{again}");
    let taken = host
        .op(json!({"type": "extensions.inspect", "url": "https://github.com/other/Sample_Recomp"}))
        .await;
    assert_eq!(taken["ok"], false, "{taken}");
    assert_eq!(taken["error"]["code"], "extension-id-taken", "{taken}");
    let reserved = host
        .op(json!({"type": "extensions.inspect", "url": "https://github.com/o/steam"}))
        .await;
    assert_eq!(reserved["ok"], false, "{reserved}");
    assert_eq!(
        reserved["error"]["code"], "extension-id-taken",
        "{reserved}"
    );
    host.shutdown().await.unwrap();
}

/// Removed and installed again, a recomp goes on with the player's saves and build. Files that
/// are not certainly its own are refused and stay as they are.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_recomp_installs_again_with_the_players_files() {
    let f = jobs_fixture();
    let location = recomp_location(&f);
    let text = json!({
        "format": 1,
        "name": "Example Recomp",
        "inputs": [{"id": "game", "label": "Your game copy", "formats": [{"type": "folder"}]}],
        "start": {"program": ["ExampleGame"]},
        "prepare": {
            "program": ["ExampleBuilder"],
            "args": ["--install-dir", "{install}"],
            "done": ["{install}/done.txt"]
        },
        "saves": ["{install}/saves"]
    })
    .to_string();
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\n: > \"$2/done.txt\"\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let url = "https://github.com/o/Sample_Recomp";
    let (_, installed) = recomp_inspect_and_install(&host, url).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let id = recomp_game_id("sample-recomp");
    let copy = host.f.base.join("game-copy");
    fs::create_dir_all(&copy).unwrap();
    let set = host
        .op(json!({"type": "game.input.set", "game": id, "input": "game", "path": copy}))
        .await;
    assert_eq!(set["ok"], true, "{set}");
    let build = host
        .op(json!({"type": "game.build", "game": id, "action": "build"}))
        .await;
    let job = finished_job(&host, build["job"]["id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    let install = location.join("Recomps/sample-recomp");
    let data = location.join("Recomps/sample-recomp.data");
    put(&install, "saves/a.sav", b"mine");
    put(&data, "home/b.sav", b"mine");
    let saves = [install.join("saves/a.sav"), data.join("home/b.sav")];

    for delete_data in [false, true] {
        let removed = host
            .op(json!({"type": "extensions.remove", "id": "sample-recomp",
                "delete_data": delete_data}))
            .await;
        assert_eq!(removed, json!({"ok": true}));
        let (_, again) = recomp_inspect_and_install(&host, url).await;
        assert_eq!(again["ok"], true, "{again}");
        for save in &saves {
            assert_eq!(fs::read(save).unwrap(), b"mine");
        }
        let game = game_builds::library_game(&host, &id).await;
        assert_eq!(game["install_state"], "built", "{game}");
        assert_eq!(game["launch_ready"], true, "{game}");
    }

    let remove = json!({"type": "extensions.remove", "id": "sample-recomp"});
    assert_eq!(host.op(remove).await, json!({"ok": true}));
    let marker = install.join(".mygs-recomp");
    let ours = fs::read(&marker).unwrap();
    // Another repository's game folder, then saves without any game folder.
    fs::write(&marker, "github.com/other/sample_recomp").unwrap();
    let (_, refused) = recomp_inspect_and_install(&host, url).await;
    assert_eq!(refused["error"]["code"], "recomp-files-kept", "{refused}");
    let away = host.f.base.join("away");
    fs::rename(&install, &away).unwrap();
    let (_, refused) = recomp_inspect_and_install(&host, url).await;
    assert_eq!(refused["error"]["code"], "recomp-files-kept", "{refused}");
    assert_eq!(fs::read(&saves[1]).unwrap(), b"mine");
    // An empty data folder is in nobody's way.
    fs::remove_dir_all(data.join("home")).unwrap();
    fs::rename(&away, &install).unwrap();
    fs::write(&marker, ours).unwrap();
    let (_, again) = recomp_inspect_and_install(&host, url).await;
    assert_eq!(again["ok"], true, "{again}");
    assert_eq!(fs::read(&saves[0]).unwrap(), b"mine");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn update_keeps_files_the_game_made() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho old\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
            ("dropped.txt", b"old drop\n", 0o644),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let install = location.join("Recomps/sample-recomp");
    put(&install, "profile/settings.ini", b"setting=1\n");
    put(&install, "saves/keep.sav", b"keep");
    put(&install, "builds/default/done.json", b"{}");
    let old_game = fs::read(install.join("ExampleGame")).unwrap();
    publish_recomp_release(
        &host.f.base,
        "o",
        "Sample_Recomp",
        &"b".repeat(40),
        "2.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho new\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build two\n", 0o755),
            ("added.txt", b"new file\n", 0o644),
        ],
    );
    let started = host
        .agreed_op(json!({
            "type": "extensions.install_release",
            "id": "sample-recomp",
            "tag": "2.0.0",
            "confirm_runs_as_user": true
        }))
        .await;
    assert_eq!(started["ok"], true, "{started}");
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(
        fs::read(install.join("ExampleGame")).unwrap(),
        b"#!/bin/sh\necho new\n"
    );
    assert_eq!(fs::read(install.join("added.txt")).unwrap(), b"new file\n");
    assert!(!install.join("dropped.txt").exists());
    assert_eq!(
        fs::read(install.join("profile/settings.ini")).unwrap(),
        b"setting=1\n"
    );
    assert_eq!(fs::read(install.join("saves/keep.sav")).unwrap(), b"keep");
    assert_eq!(
        fs::read(install.join("builds/default/done.json")).unwrap(),
        b"{}"
    );
    let previous = location.join("Recomps/sample-recomp.previous-release");
    assert_eq!(fs::read(previous.join("ExampleGame")).unwrap(), old_game);
    assert_eq!(
        fs::read(previous.join("dropped.txt")).unwrap(),
        b"old drop\n"
    );
    assert!(!location.join("Recomps/sample-recomp.staging").exists());
    let version = host.f.inputs.extensions.join("sample-recomp/2.0.0");
    let state: Value =
        serde_json::from_slice(&fs::read(version.join("reader-state.json")).unwrap()).unwrap();
    assert_eq!(state["stale"], true, "{state}");
    let files: Vec<&str> = state["release_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(files.contains(&"ExampleGame"), "{files:?}");
    assert!(files.contains(&"added.txt"), "{files:?}");
    assert!(!files.contains(&"dropped.txt"), "{files:?}");
    let list = host.op(json!({"type": "extensions.list"})).await;
    let entry = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap();
    assert_eq!(entry["version"], "2.0.0", "{entry}");
    assert_eq!(entry["previous_version"], "1.0.0", "{entry}");
    assert_eq!(entry["status"], "ready", "{entry}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_loads_as_a_builtin_after_restart() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh.clone()),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    host.shutdown().await.unwrap();
    let Host { f, .. } = host;
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    let entry = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap_or_else(|| panic!("the recomp is listed after restart: {list}"));
    assert_eq!(entry["status"], "ready", "{entry}");
    assert_eq!(entry["version"], "1.0.0", "{entry}");
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    assert_eq!(code, 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        library["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["id"] == recomp_game_id("sample-recomp")),
        "{library}"
    );
    assert!(location.join("Recomps/sample-recomp/ExampleGame").is_file());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_build_and_launch_plan_validate() {
    let f = jobs_fixture();
    let location = recomp_location(&f);
    let text = json!({
        "format": 1,
        "name": "Example Recomp",
        "inputs": [{
            "id": "game",
            "label": "Your game copy",
            "formats": [{"type": "folder"}]
        }],
        "start": {"program": ["ExampleGame"]},
        "prepare": {
            "program": ["ExampleBuilder"],
            "args": ["--install-dir", "{install}"],
            "done": ["{install}/done.txt"]
        }
    })
    .to_string();
    let builder = b"#!/bin/sh\nprintf 'progress 0.5 x\\n'\n: > \"$2/done.txt\"\n";
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", builder, 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let id = recomp_game_id("sample-recomp");
    let copy = host.f.base.join("game-copy");
    fs::create_dir_all(&copy).unwrap();
    let set = host
        .op(json!({"type": "game.input.set", "game": id, "input": "game", "path": copy}))
        .await;
    assert_eq!(set["ok"], true, "{set}");
    let build = host
        .op(json!({"type": "game.build", "game": id, "action": "build"}))
        .await;
    assert_eq!(build["ok"], true, "{build}");
    let job = finished_job(&host, build["job"]["id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    let install = location.join("Recomps/sample-recomp");
    assert!(install.join("done.txt").is_file());
    let resolved = launch_resolver::resolve_with_target(&host.api(), &phone(), &id, None)
        .await
        .unwrap();
    assert_eq!(
        resolved.executable,
        fs::canonicalize(install.join("ExampleGame")).unwrap()
    );
    host.shutdown().await.unwrap();
}

/// The whole way of a recomp that builds from a dump: it needs the copy, takes a `.nup` or the
/// folder, needs its setup, builds into its own folder and starts with its profile there.
#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_goes_from_the_chosen_copy_over_setup_to_play() {
    let f = jobs_fixture();
    let location = recomp_location(&f);
    let label = "Your game dump for Example Console 2, version 131072 (build e0f3ccfa): one .nup file, or the folder that holds its romfs and exefs.";
    let text = json!({
        "format": 1,
        "name": "Example Recomp",
        "inputs": [{
            "id": "game", "label": label, "role": "game",
            "formats": [{"type": "file"}, {"type": "folder"}],
            "check": {"nup_build_id": "e0f3ccfa"}
        }],
        "start": {"program": ["Example.exe", "Example"], "args": ["--profile", "{install}/profile"]},
        "prepare": {
            "program": ["Example.exe", "Example"],
            "args": ["build", "--game", "{input:game}", "--profile", "{install}/profile",
                "--output", "{install}/builds/default"],
            "done": ["{install}/builds/default/build.json"],
            "options": [{"id": "all_shaders", "label": "Compile all shaders", "default": false,
                "args": ["--compile-shaders", "all"]}]
        }
    })
    .to_string();
    let program = b"#!/bin/sh\n[ \"$1\" = build ] || exit 1\nmkdir -p \"$7\"\necho \"$*\" > \"$7/build.json\"\n";
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[("Example", program, 0o755)],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let id = recomp_game_id("sample-recomp");
    let game = game_builds::library_game(&host, &id).await;
    assert_eq!(game["install_state"], "needs_input", "{game}");
    assert_eq!(
        game["needs_input"]["label"],
        "Your game dump for Example Console 2, version 131072"
    );
    assert_eq!(game["needs_input"]["help"], label);
    assert_eq!(game["needs_input"]["kind"], "any");
    assert_eq!(game["needs_input"]["extensions"], json!(["nup"]));

    let folder = host.f.base.join("copy");
    let mut build_id = [0u8; 32];
    build_id[..4].copy_from_slice(&[0xe0, 0xf3, 0xcc, 0xfa]);
    write_nso_folder(&folder, build_id);
    let file = host.f.base.join("copy.nup");
    fs::write(&file, b"PFS0").unwrap();
    let install = fs::canonicalize(location.join("Recomps/sample-recomp")).unwrap();
    for copy in [&folder, &file] {
        let set = host
            .op(json!({"type": "game.input.set", "game": id, "input": "game", "path": copy}))
            .await;
        assert_eq!(set["ok"], true, "{set}");
        assert_eq!(
            host.op(json!({"type": "reload-library", "wait": true}))
                .await,
            json!({"ok": true})
        );
        let game = game_builds::library_game(&host, &id).await;
        assert!(game["needs_input"].is_null(), "{game}");
        let build = host
            .op(json!({"type": "game.build", "game": id, "action": "build"}))
            .await;
        assert_eq!(build["ok"], true, "{build}");
        let job = finished_job(&host, build["job"]["id"].as_str().unwrap()).await;
        assert_eq!(job["phase"]["state"], "completed", "{job}");
        let built = fs::read_to_string(install.join("builds/default/build.json")).unwrap();
        assert_eq!(
            built.trim(),
            format!(
                "build --game {} --profile {i}/profile --output {i}/builds/default",
                copy.display(),
                i = install.display()
            )
        );
    }
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let game = game_builds::library_game(&host, &id).await;
    assert_eq!(game["install_state"], "built", "{game}");
    assert_eq!(game["launch_ready"], true, "{game}");
    let resolved = launch_resolver::resolve_with_target(&host.api(), &phone(), &id, None)
        .await
        .unwrap();
    assert_eq!(resolved.executable, install.join("Example"));
    assert_eq!(
        resolved.args,
        [
            "--profile".to_owned(),
            format!("{}/profile", install.display())
        ]
    );
    host.shutdown().await.unwrap();
}

const LOCAL: &str = "11111111-2222-4333-8444-555555555555";

fn local_client() -> TrustedClient {
    TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: LOCAL.into(),
        name: "This host".into(),
    }
}

fn local_host_profile(f: &Fixture) {
    let profile = f.base.join("profile");
    let local = profile.join("local");
    let identity = local.join("identity");
    fs::create_dir_all(&local).unwrap();
    for dir in [&profile, &local] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(&identity, LOCAL.as_bytes()).unwrap();
    fs::set_permissions(&identity, fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_install_creates_its_data_folder_and_launches_locally() {
    let f = fixture();
    local_host_profile(&f);
    let location = recomp_location(&f);
    let text = json!({
        "format": 1,
        "name": "Example Recomp",
        "start": {"program": ["ExampleGame"]},
        "saves": ["{data}/save.sav"]
    })
    .to_string();
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let ext_data = host.f.inputs.extensions.join("sample-recomp/data");
    assert!(
        ext_data.is_dir(),
        "the recomp install creates its extension data folder"
    );
    assert_eq!(ext_data.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let id = recomp_game_id("sample-recomp");
    let install = location.join("Recomps/sample-recomp");
    let executable = fs::canonicalize(install.join("ExampleGame")).unwrap();
    let (resolved, _) =
        launch_resolver::resolve_local_planned(&host.api(), &local_client(), &id, None, None)
            .await
            .unwrap();
    assert_eq!(resolved.executable, executable);

    // A removed extension data folder is recreated by the next scan.
    fs::remove_dir_all(&ext_data).unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    assert!(ext_data.is_dir());
    assert_eq!(ext_data.metadata().unwrap().mode() & 0o777, 0o700);
    let (resolved, _) =
        launch_resolver::resolve_local_planned(&host.api(), &local_client(), &id, None, None)
            .await
            .unwrap();
    assert_eq!(resolved.executable, executable);

    // Only the extension data folder is created; missing game folders stay unavailable.
    let stored_data = location.join("Recomps/sample-recomp.data");
    fs::remove_dir_all(&install).unwrap();
    fs::remove_dir_all(&stored_data).unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    assert!(!install.exists());
    assert!(!stored_data.exists());
    assert!(ext_data.is_dir());
    let listed = host.op(json!({"type": "extensions.list"})).await;
    assert!(
        listed["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["id"] != "sample-recomp"),
        "{listed}"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_recomp_data_folder_is_a_typed_launch_refusal() {
    let f = fixture();
    local_host_profile(&f);
    recomp_location(&f);
    let text = json!({
        "format": 1,
        "name": "Example Recomp",
        "start": {"program": ["ExampleGame"]},
        "saves": ["{data}/save.sav"]
    })
    .to_string();
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let ext_data = host.f.inputs.extensions.join("sample-recomp/data");
    let id = recomp_game_id("sample-recomp");
    // The install's debounced reload re-creates the folder and the host exposes no sign it ran.
    let mut error = None;
    for _ in 0..100 {
        let _ = fs::remove_dir_all(&ext_data);
        match launch_resolver::resolve_local_planned(&host.api(), &local_client(), &id, None, None)
            .await
        {
            Err(e) => {
                error = Some(e);
                break;
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let error = error.expect("the launch is refused once the folder stays missing");
    let typed = error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .unwrap_or_else(|| panic!("the refusal keeps its code: {error:#}"));
    assert_eq!(typed.code, "game-folder-missing");
    assert_eq!(typed.message, "The game's folder is missing. Reinstall it.");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_whose_data_folder_cannot_be_created_is_unavailable_in_the_library() {
    let f = fixture();
    local_host_profile(&f);
    recomp_location(&f);
    let text = json!({
        "format": 1,
        "name": "Example Recomp",
        "start": {"program": ["ExampleGame"]},
        "saves": ["{data}/save.sav"]
    })
    .to_string();
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let ext = host.f.inputs.extensions.join("sample-recomp");
    let ext_data = ext.join("data");
    fs::remove_dir_all(&ext_data).unwrap();
    // A read-only extension folder makes the scan's data folder creation fail.
    fs::set_permissions(&ext, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let listed = host.op(json!({"type": "extensions.list"})).await;
    let entry = listed["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap_or_else(|| panic!("the recomp stays listed: {listed}"));
    assert_eq!(entry["status"], "error", "{entry}");
    let (status, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    assert_eq!(status, 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    let id = recomp_game_id("sample-recomp");
    let game = library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .unwrap_or_else(|| panic!("the recomp game stays in the library: {library}"));
    assert_eq!(game["launch_ready"], false, "{game}");
    assert_eq!(game["readiness_reason"], "extension-unavailable", "{game}");
    fs::set_permissions(&ext, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    assert!(ext_data.is_dir());
    let listed = host.op(json!({"type": "extensions.list"})).await;
    let entry = listed["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap();
    assert_eq!(entry["status"], "ready", "{entry}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_extension_keeps_its_old_missing_data_behaviour() {
    let f = fixture();
    local_host_profile(&f);
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let native_data = host.f.inputs.extensions.join("testemu/data");
    empty_away(&native_data);
    let reply = host
        .op(json!({"type": "start-local-game", "game": ext_id("a")}))
        .await;
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(
        reply["error"]["code"].is_null(),
        "the recomp folder refusal does not apply to native extensions: {reply}"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn native_extensions_are_unchanged() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let inspected = host
        .op(json!({"type": "extensions.inspect", "url": "https://github.com/o/r"}))
        .await;
    assert_eq!(inspected["ok"], true, "{inspected}");
    assert_eq!(inspected["summary"]["id"], "testemu", "{inspected}");
    assert_eq!(inspected["summary"]["kind"], Value::Null, "{inspected}");
    assert_eq!(
        inspected["summary"]["method"]["kind"], "release",
        "{inspected}"
    );
    let list = host.op(json!({"type": "extensions.list"})).await;
    assert_eq!(list["extensions"][0]["id"], "testemu", "{list}");
    assert_eq!(list["extensions"][0]["status"], "ready", "{list}");
    assert_eq!(list["extensions"][0]["version"], "1.0.0", "{list}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_wrong_game_copy_reaches_the_owner_as_input_wrong_copy() {
    let f = fixture();
    recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let game = recomp_game_id("sample-recomp");
    let wrong = host.f.base.join("wrong-copy");
    write_nso_folder(
        &wrong,
        [
            0x11, 0x22, 0x33, 0x44, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0,
        ],
    );
    let refused = host
        .op(json!({"type": "game.input.set", "game": game, "input": "game", "path": wrong}))
        .await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["error"]["code"], "input-wrong-copy", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("e0f3ccfa"),
        "{refused}"
    );
    let good = host.f.base.join("good-copy");
    write_nso_folder(
        &good,
        [
            0xe0, 0xf3, 0xcc, 0xfa, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0,
        ],
    );
    let accepted = host
        .op(json!({"type": "game.input.set", "game": game, "input": "game", "path": good}))
        .await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert_eq!(accepted["state"]["state"], "ok", "{accepted}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn update_moves_a_game_made_file_to_kept_before_replacing_it() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho old\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let install = location.join("Recomps/sample-recomp");
    put(&install, "profile/settings.ini", b"owner=1\n");
    publish_recomp_release(
        &host.f.base,
        "o",
        "Sample_Recomp",
        &"b".repeat(40),
        "2.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho new\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
            ("profile/settings.ini", b"release=2\n", 0o644),
        ],
    );
    let started = host
        .agreed_op(json!({
            "type": "extensions.install_release",
            "id": "sample-recomp",
            "tag": "2.0.0",
            "confirm_runs_as_user": true
        }))
        .await;
    assert_eq!(started["ok"], true, "{started}");
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(
        fs::read(install.join("profile/settings.ini")).unwrap(),
        b"release=2\n"
    );
    let kept = location.join("Recomps/sample-recomp.data/kept/2.0.0/profile/settings.ini");
    assert_eq!(fs::read(&kept).unwrap(), b"owner=1\n");
    let previous = location.join("Recomps/sample-recomp.previous-release");
    assert!(!previous.join("profile/settings.ini").exists());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_update_is_finished_at_the_next_scan() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho old\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let crash = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = crash.clone();
    let mut config = fixture_installer_config(gh);
    config.crash_after_recomp_swap = Some(std::sync::Arc::new(move || {
        flag.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    publish_recomp_release(
        &host.f.base,
        "o",
        "Sample_Recomp",
        &"b".repeat(40),
        "2.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho new\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build two\n", 0o755),
            ("added.txt", b"added\n", 0o644),
        ],
    );
    crash.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = host
        .agreed_op(json!({
            "type": "extensions.install_release",
            "id": "sample-recomp",
            "tag": "2.0.0",
            "confirm_runs_as_user": true
        }))
        .await;
    assert_eq!(started["ok"], true, "{started}");
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "failed", "{job}");
    crash.store(false, std::sync::atomic::Ordering::SeqCst);
    let install = location.join("Recomps/sample-recomp");
    assert_eq!(
        fs::read(install.join("ExampleGame")).unwrap(),
        b"#!/bin/sh\necho new\n"
    );
    // The next scan finishes the version switch from the kept staging.
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    assert_eq!(
        fs::read_to_string(host.f.inputs.extensions.join("sample-recomp/.current"))
            .unwrap()
            .trim(),
        "2.0.0"
    );
    assert_eq!(
        fs::read(install.join("ExampleGame")).unwrap(),
        b"#!/bin/sh\necho new\n"
    );
    assert_eq!(fs::read(install.join("added.txt")).unwrap(), b"added\n");
    assert!(!location.join("Recomps/sample-recomp.staging").exists());
    let list = host.op(json!({"type": "extensions.list"})).await;
    let entry = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap();
    assert_eq!(entry["version"], "2.0.0", "{entry}");
    assert_eq!(entry["status"], "ready", "{entry}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_of_a_recomp_is_refused() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho old\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    publish_recomp_release(
        &host.f.base,
        "o",
        "Sample_Recomp",
        &"b".repeat(40),
        "2.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho new\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build two\n", 0o755),
        ],
    );
    let started = host
        .agreed_op(json!({
            "type": "extensions.install_release",
            "id": "sample-recomp",
            "tag": "2.0.0",
            "confirm_runs_as_user": true
        }))
        .await;
    assert_eq!(started["ok"], true, "{started}");
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    let refused = host
        .op(json!({"type": "extensions.rollback", "id": "sample-recomp"}))
        .await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(
        refused["error"]["code"], "recomp-rollback-unsupported",
        "{refused}"
    );
    let older = host
        .agreed_op(json!({
            "type": "extensions.install_release",
            "id": "sample-recomp",
            "tag": "1.0.0",
            "confirm_runs_as_user": true
        }))
        .await;
    assert_eq!(older["ok"], true, "{older}");
    let job = finished_job(&host, older["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "failed", "{job}");
    assert_eq!(
        job["last_error_code"], "recomp-rollback-unsupported",
        "{job}"
    );
    assert_eq!(
        fs::read(location.join("Recomps/sample-recomp/ExampleGame")).unwrap(),
        b"#!/bin/sh\necho new\n"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_a_location_does_not_move_an_installed_recomp() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let other = host.f.base.join("other-games");
    fs::create_dir_all(&other).unwrap();
    put(
        &mygs_library::layout::data(&host.f.inputs.data_home),
        "locations.json",
        json!({"version": 2, "entries": [{"path": other, "default": true}]})
            .to_string()
            .as_bytes(),
    );
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    assert!(location.join("Recomps/sample-recomp/ExampleGame").is_file());
    assert!(!other.join("Recomps/sample-recomp").exists());
    assert!(!other.join("Recomps/sample-recomp.data").exists());
    assert!(!other.join("Recomps").exists());
    let list = host.op(json!({"type": "extensions.list"})).await;
    let entry = list["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap();
    assert_eq!(entry["status"], "ready", "{entry}");
    assert_eq!(entry["version"], "1.0.0", "{entry}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_folder_is_never_overwritten() {
    let f = fixture();
    let location = recomp_location(&f);
    let foreign = location.join("Recomps/sample-recomp");
    put(&foreign, "important.txt", b"keep me\n");
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], false, "{installed}");
    assert_eq!(
        installed["error"]["code"], "recomp-folder-taken",
        "{installed}"
    );
    assert_eq!(
        fs::read(foreign.join("important.txt")).unwrap(),
        b"keep me\n"
    );
    assert!(!foreign.join("ExampleGame").exists());
    assert!(!foreign.join(".mygs-recomp").exists());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_symlinked_game_folder_is_refused() {
    let f = fixture();
    let location = recomp_location(&f);
    let outside = f.base.join("outside");
    put(&outside, "keep.txt", b"outside\n");
    fs::create_dir_all(location.join("Recomps")).unwrap();
    std::os::unix::fs::symlink(&outside, location.join("Recomps/sample-recomp")).unwrap();
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], false, "{installed}");
    assert_eq!(
        installed["error"]["code"], "recomp-folder-taken",
        "{installed}"
    );
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"outside\n");
    assert!(!outside.join("ExampleGame").exists());
    assert!(!outside.join(".mygs-recomp").exists());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_used_by_another_extension_is_refused() {
    let f = fixture();
    let location = recomp_location(&f);
    put(
        &mygs_library::layout::data(&f.inputs.data_home),
        "locations.json",
        json!({
            "version": 2,
            "entries": [{"path": location, "default": true}],
            "sources": {"aaa": location.join("Recomps/sample-recomp")}
        })
        .to_string()
        .as_bytes(),
    );
    let ext = f.inputs.extensions.join("aaa");
    let version = ext.join("1.0.0");
    fs::create_dir_all(&version).unwrap();
    put(
        &version,
        "myextension.toml",
        b"id = \"aaa\"\nname = \"Other\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\nprotocol = 3\nroles = [\"emulator\"]\ngames_folder = \"sample-recomp\"\nadapter = \"bin/a\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n[install.release]\nasset = \"e.tar\"\nsha256_asset = \"e.sha\"\n",
    );
    fs::write(ext.join(".current"), "1.0.0").unwrap();
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], false, "{installed}");
    assert_eq!(
        installed["error"]["code"], "extension-id-taken",
        "{installed}"
    );
    assert!(!location.join("Recomps/sample-recomp/ExampleGame").exists());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_file_that_differs_from_the_inspected_one_is_refused() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let changed = {
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["start"]["args"] = json!(["--keep"]);
        v["prepare"]["program"] = json!(["OtherBuilder"]);
        v.to_string()
    };
    let sha = "a".repeat(40);
    let gh = publish_recomp_release_with_archive(
        &f.base,
        "o",
        "Sample_Recomp",
        &sha,
        "1.0.0",
        false,
        &text,
        &changed,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], false, "{installed}");
    assert_eq!(installed["code"], "recomp-file-changed", "{installed}");
    let items = installed["changes"]["items"].as_array().unwrap();
    let kinds: Vec<_> = items.iter().map(|item| &item["kind"]).collect();
    assert_eq!(kinds, ["programs", "arguments"], "{installed}");
    assert!(!location.join("Recomps/sample-recomp/ExampleGame").exists());
    // The repository file now matches the release: inspecting again shows the new confirmation.
    put(
        &host.f.base.join("recomp-forge"),
        &format!("raw/o/Sample_Recomp/{sha}/recomplauncher.json/_"),
        changed.as_bytes(),
    );
    let again = host
        .op(json!({"type": "extensions.inspect", "url": "https://github.com/o/Sample_Recomp"}))
        .await;
    assert_eq!(again["ok"], true, "{again}");
    let programs: Vec<&str> = again["summary"]["method"]["programs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    assert!(programs.contains(&"OtherBuilder"), "{programs:?}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_game_location_installs_a_recomp_at_the_resolved_path() {
    let f = fixture();
    let real = f.base.join("real-games");
    fs::create_dir_all(&real).unwrap();
    let link = f.base.join("linked-games");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    put(
        &mygs_library::layout::data(&f.inputs.data_home),
        "locations.json",
        json!({"version": 2, "entries": [{"path": link, "default": true}]})
            .to_string()
            .as_bytes(),
    );
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    assert!(real.join("Recomps/sample-recomp/ExampleGame").is_file());
    assert!(real.join("Recomps/sample-recomp.data").is_dir());
    let root = fs::canonicalize(&real).unwrap();
    let version = host.f.inputs.extensions.join("sample-recomp/1.0.0");
    let state: Value =
        serde_json::from_slice(&fs::read(version.join("reader-state.json")).unwrap()).unwrap();
    assert_eq!(
        PathBuf::from(state["install"].as_str().unwrap()),
        root.join("Recomps/sample-recomp"),
        "{state}"
    );
    assert_eq!(
        PathBuf::from(state["data"].as_str().unwrap()),
        root.join("Recomps/sample-recomp.data"),
        "{state}"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_journal_naming_a_version_outside_the_extension_is_refused() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho old\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let ext = host.f.inputs.extensions.join("sample-recomp");
    let install = location.join("Recomps/sample-recomp");
    let state_file = ext.join("1.0.0/reader-state.json");
    let staging = location.join("Recomps/sample-recomp.staging");
    put(&staging, "ExampleGame", b"#!/bin/sh\necho escaped\n");
    let version_staging = ext.join(".staging-test");
    fs::create_dir_all(version_staging.join("tree")).unwrap();
    let mut state: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
    state["update"] = json!({
        "old_files": ["ExampleGame"],
        "new_files": ["ExampleGame"],
        "staging_dir": staging,
        "phase": "swapping",
        "new_version": "../escape",
        "version_staging": version_staging
    });
    fs::write(&state_file, state.to_string()).unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    assert_eq!(
        fs::read(install.join("ExampleGame")).unwrap(),
        b"#!/bin/sh\necho old\n"
    );
    assert_eq!(
        fs::read_to_string(ext.join(".current")).unwrap().trim(),
        "1.0.0"
    );
    assert!(!host.f.inputs.extensions.join("escape").exists());
    assert!(!ext.join("2.0.0").exists());
    let listed = host.op(json!({"type": "extensions.list"})).await;
    let entry = listed["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap_or_else(|| panic!("the recomp stays listed: {listed}"));
    assert_eq!(entry["version"], "1.0.0", "{entry}");
    assert_eq!(entry["status"], "ready", "{entry}");
    let state: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(state["update"]["phase"], "failed", "{state}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_staging_folder_at_recovery_leaves_the_recomp_listed() {
    let f = fixture();
    let location = recomp_location(&f);
    let text = recomp_json("Example Recomp");
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho old\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build\n", 0o755),
        ],
    );
    let crash = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = crash.clone();
    let mut config = fixture_installer_config(gh);
    config.crash_after_recomp_swap = Some(std::sync::Arc::new(move || {
        flag.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    publish_recomp_release(
        &host.f.base,
        "o",
        "Sample_Recomp",
        &"b".repeat(40),
        "2.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho new\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\necho build two\n", 0o755),
            ("added.txt", b"added\n", 0o644),
        ],
    );
    crash.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = host
        .agreed_op(json!({
            "type": "extensions.install_release",
            "id": "sample-recomp",
            "tag": "2.0.0",
            "confirm_runs_as_user": true
        }))
        .await;
    assert_eq!(started["ok"], true, "{started}");
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "failed", "{job}");
    crash.store(false, std::sync::atomic::Ordering::SeqCst);
    let ext = host.f.inputs.extensions.join("sample-recomp");
    for entry in fs::read_dir(&ext).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".staging-") {
            fs::remove_dir_all(entry.path()).unwrap();
        }
    }
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let install = location.join("Recomps/sample-recomp");
    assert_eq!(
        fs::read(install.join("ExampleGame")).unwrap(),
        b"#!/bin/sh\necho new\n"
    );
    assert_eq!(fs::read(install.join("added.txt")).unwrap(), b"added\n");
    assert_eq!(
        fs::read_to_string(ext.join(".current")).unwrap().trim(),
        "1.0.0"
    );
    assert!(!ext.join("2.0.0").exists());
    let state_file = ext.join("1.0.0/reader-state.json");
    let state: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(state["update"]["phase"], "failed", "{state}");
    assert_eq!(state["stale"], true, "{state}");
    let listed = host.op(json!({"type": "extensions.list"})).await;
    let entry = listed["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap_or_else(|| panic!("the recomp stays listed: {listed}"));
    assert_eq!(entry["version"], "1.0.0", "{entry}");
    assert_eq!(entry["status"], "ready", "{entry}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_extension_with_an_unreadable_current_manifest_can_roll_back() {
    let f = fixture();
    let gh = f.base.join("fx-testemu/gh");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    publish_extension(&host.f.base, "testemu", "1.1.0");
    fs::write(host.f.data.join("version"), "1.1.0").unwrap();
    let installed = host
        .agreed_op(json!({
            "type": "extensions.install",
            "url": "https://github.com/o/r",
            "commit": SHA,
            "confirm_runs_as_user": true
        }))
        .await;
    assert_eq!(installed["ok"], true, "{installed}");
    let root = host.f.inputs.extensions.join("testemu");
    fs::write(root.join("1.1.0/myextension.toml"), b"not = [valid").unwrap();
    let rolled = host
        .op(json!({"type": "extensions.rollback", "id": "testemu"}))
        .await;
    assert_eq!(
        rolled,
        json!({"ok": true, "id": "testemu", "version": "1.0.0"}),
        "{rolled}"
    );
    assert_eq!(
        fs::read_to_string(root.join(".current")).unwrap().trim(),
        "1.0.0"
    );
    host.shutdown().await.unwrap();
}

/// Saves of another install come over through the control socket: only after the setup, only the
/// ones the owner was shown, and with a backup of what they replace.
#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_takes_over_the_saves_of_another_install() {
    let f = jobs_fixture();
    let location = recomp_location(&f);
    let text = json!({
        "format": 1,
        "name": "Example Recomp",
        "inputs": [{"id": "game", "label": "Your game copy", "formats": [{"type": "folder"}]}],
        "start": {"program": ["ExampleGame"]},
        "prepare": {
            "program": ["ExampleBuilder"],
            "args": ["--install-dir", "{install}"],
            "done": ["{install}/done.txt"]
        },
        "saves": ["{install}/profile/saves/save", "{local}/example/save"]
    })
    .to_string();
    let gh = publish_recomp_release(
        &f.base,
        "o",
        "Sample_Recomp",
        &"a".repeat(40),
        "1.0.0",
        false,
        &text,
        true,
        &[
            ("ExampleGame", b"#!/bin/sh\necho game\n", 0o755),
            ("ExampleBuilder", b"#!/bin/sh\n: > \"$2/done.txt\"\n", 0o755),
        ],
    );
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let (_, installed) =
        recomp_inspect_and_install(&host, "https://github.com/o/Sample_Recomp").await;
    assert_eq!(installed["ok"], true, "{installed}");
    let id = recomp_game_id("sample-recomp");
    let old = host.f.base.join("other-launcher/p-1");
    put(&old, "saves/save/slot/a.sav", b"hours of play");
    let check = json!({"type": "game.saves.check", "game": id, "path": old});
    let early = host.op(check.clone()).await;
    assert_eq!(early["error"]["code"], "saves-setup-first", "{early}");

    let copy = host.f.base.join("game-copy");
    fs::create_dir_all(&copy).unwrap();
    host.op(json!({"type": "game.input.set", "game": id, "input": "game", "path": copy}))
        .await;
    let build = host
        .op(json!({"type": "game.build", "game": id, "action": "build"}))
        .await;
    let job = finished_job(&host, build["job"]["id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let save = location.join("Recomps/sample-recomp/profile/saves/save/slot/a.sav");

    let nothing = host
        .op(json!({"type": "game.saves.check", "game": id, "path": copy}))
        .await;
    assert_eq!(nothing["error"]["code"], "saves-not-found", "{nothing}");
    let seen = host.op(check.clone()).await;
    assert_eq!(seen["ok"], true, "{seen}");
    assert_eq!(seen["found"]["files"], 1, "{seen}");
    assert_eq!(seen["existing"], json!(null), "{seen}");
    assert!(!save.exists());
    let bring = |token: &Value| json!({"type": "game.saves.bring", "game": id, "path": old, "token": token});
    let unseen = host.op(bring(&json!("0"))).await;
    assert_eq!(unseen["error"]["code"], "saves-changed", "{unseen}");
    assert!(!save.exists());
    let done = host.op(bring(&seen["token"])).await;
    assert_eq!(done, json!({"ok": true, "backup": null}));
    assert_eq!(fs::read(&save).unwrap(), b"hours of play");

    // A second time over saves that are there now: they are shown, and kept as a backup.
    fs::write(&save, b"played on here").unwrap();
    let seen = host.op(check).await;
    assert_eq!(seen["existing"]["files"], 1, "{seen}");
    let done = host.op(bring(&seen["token"])).await;
    let backup = done["backup"].as_str().unwrap();
    assert_eq!(fs::read(&save).unwrap(), b"hours of play");
    let restored = host
        .op(json!({"type": "progress.backups.restore", "gameId": id, "backupId": backup}))
        .await;
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(fs::read(&save).unwrap(), b"played on here");
    assert_eq!(
        fs::read(old.join("saves/save/slot/a.sav")).unwrap(),
        b"hours of play"
    );
    host.shutdown().await.unwrap();
}
