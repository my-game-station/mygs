//! A protocol 3 store-type adapter backed by a JSON fixture, for tests of the host's
//! `ExtensionStore`. It mirrors the `Store` contract's methods one for one.
//!
//! TEST-ONLY files in its data folder (its working directory): `fixture.json` (store name,
//! capabilities, declared optional methods as `features`, password, token and games; defaults
//! below), `mode` (`hang`, `crash`, `garbage`, `crash-mid-job`, `no-account`: answers no
//! `account.*` method), `version` (the adapter version, default 1.0.0), `starts` (one
//! line per start), `crashed-read` (written by `crash` mode before its one crashing read),
//! `client-missing` (the store's launcher is missing: `launch.plan` errs and `store.readiness`
//! fails with `client-required`) and `installed/<game>` (the folder a finished download wrote). The account token is kept only
//! through the host's `secret.get` and `secret.set`, never in a file. Written by it:
//! `launch-plan.json` (the last `launch.plan` params) and `library-calls` (one line per
//! `store.library`). A fixture game may name an `extra_installation` path beside its installed
//! folder. Its extension page has the launcher button `open`, `remote` unless
//! `launcher-local` exists; that launch runs `--launcher`, which waits to be stopped.
use mygs_extension::frame::{read_blocking, write_blocking};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs;
use std::io::{Stdin, Stdout, Write};
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

type Failure = (&'static str, String);

fn mode() -> String {
    fs::read_to_string("mode")
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn fixture() -> Value {
    let mut f = json!({
        "name": "Test Store",
        "capabilities": ["account", "download", "uninstall", "launch"],
        "cloud": "none",
        "features": ["store.route_facts", "store.readiness", "jobs", "page"],
        "password": "fixture-password",
        "token": "fixture-token-0f3a9c",
        "games": [
            {"id": "alpha", "title": "Alpha"},
            {"id": "beta", "title": "Beta", "installed": true}
        ]
    });
    if let Some(Value::Object(over)) = fs::read_to_string("fixture.json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
    {
        for (k, v) in over {
            f[k] = v;
        }
    }
    f
}

fn game(id: &str) -> Result<Value, Failure> {
    fixture()["games"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|g| g["id"] == id)
        .cloned()
        .ok_or(("game-unknown", format!("No game {id}")))
}

/// The folder a finished download wrote, or the fixture's preinstalled flag.
fn installed(g: &Value) -> Option<PathBuf> {
    let id = g["id"].as_str()?;
    if let Ok(path) = fs::read_to_string(Path::new("installed").join(id)) {
        return Some(PathBuf::from(path.trim()));
    }
    (g["installed"] == true).then(|| std::env::current_dir().unwrap().join("games").join(id))
}

fn store_game(g: &Value) -> Value {
    let path = installed(g);
    let mut out = json!({
        "id": g["id"],
        "title": g["title"],
        "artwork": {},
        "platform": "linux",
        "platforms": ["linux"],
        "install": if path.is_some() { "installed" } else { "not_installed" },
    });
    if let Some(path) = path {
        out["build"] = json!("1");
        let mut installations =
            vec![json!({"id": "mygs", "path": path, "owner": {"owner": "mygs"}})];
        if let Some(extra) = g["extra_installation"].as_str() {
            installations.push(json!({"id": "extra", "path": extra, "owner": {"owner": "mygs"}}));
        }
        out["installations"] = json!(installations);
    }
    out
}

struct Io {
    input: Stdin,
    out: Stdout,
    /// Host requests that arrived while this adapter waited for a host reply.
    queued: VecDeque<Value>,
    next: u64,
}

impl Io {
    fn send(&mut self, v: &Value) {
        write_blocking(&mut self.out, v).unwrap();
    }

    fn next_request(&mut self) -> Option<Value> {
        if let Some(m) = self.queued.pop_front() {
            return Some(m);
        }
        read_blocking(&mut self.input.lock()).ok()
    }

    /// An adapter-to-host call; waits for its reply.
    fn host(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.next += 1;
        let id = format!("h{}", self.next);
        self.send(&json!({"id": id, "method": method, "params": params}));
        loop {
            let m = read_blocking(&mut self.input.lock())
                .map_err(|_| ("store-failed", "host gone".into()))?;
            if m.get("method").is_some() {
                self.queued.push_back(m);
            } else if m["id"] == id.as_str() {
                return match m.get("error") {
                    Some(e) => Err(("keyring-locked", e.to_string())),
                    None => Ok(m["result"].clone()),
                };
            }
        }
    }

    fn token(&mut self) -> Result<Option<String>, Failure> {
        Ok(self.host("secret.get", json!({"key": "token"}))?["value"]
            .as_str()
            .map(str::to_owned))
    }

    fn account(&mut self) -> Result<Value, Failure> {
        Ok(match self.token()? {
            Some(_) => json!({"state": "connected", "name": "Tester"}),
            None => json!({"state": "signed_out"}),
        })
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--store-job") {
        return job_worker();
    }
    if std::env::args().nth(1).as_deref() == Some("--job") {
        return setup_worker();
    }
    if std::env::args().nth(1).as_deref() == Some("--launcher") {
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("starts")
    {
        let _ = writeln!(f, "{}", std::process::id());
    }
    let mut io = Io {
        input: std::io::stdin(),
        out: std::io::stdout(),
        queued: VecDeque::new(),
        next: 0,
    };
    // Sign-in in progress: the password step was shown.
    let mut asked = false;
    while let Some(msg) = io.next_request() {
        let method = msg["method"].as_str().unwrap_or("").to_owned();
        let id = msg["id"].clone();
        let params = msg["params"].clone();
        let mode = mode();
        if method == "hello" {
            // The host's hello params, for tests of what it tells the adapter.
            let _ = fs::write("hello.json", params.to_string());
        }
        if method != "hello" {
            match mode.as_str() {
                "hang" => continue,
                "crash" if method == "account.sign_in_step" => std::process::exit(3),
                "crash" if method == "account.get" && !Path::new("crashed-read").exists() => {
                    fs::write("crashed-read", "").unwrap();
                    std::process::exit(3);
                }
                "no-account" if method.starts_with("account.") => {
                    io.send(&json!({"id": id, "error": {"code": "unsupported",
                        "message": format!("{method} is not answered")}}));
                    continue;
                }
                // An account claiming the built-in store's waiting flag.
                "waiting" if method == "account.get" => {
                    io.send(&json!({"id": id, "result": {"state": "signed_out", "waiting": true}}));
                    continue;
                }
                "garbage" => {
                    io.send(&json!({"id": id, "result": {"games": 7, "state": [1]}}));
                    continue;
                }
                _ => {}
            }
        }
        let reply = handle(&mut io, &method, &params, &mut asked);
        let message = match reply {
            Ok(result) => json!({"id": id, "result": result}),
            Err((code, message)) => {
                json!({"id": id, "error": {"code": code, "message": message}})
            }
        };
        io.send(&message);
    }
}

fn handle(io: &mut Io, method: &str, p: &Value, asked: &mut bool) -> Result<Value, Failure> {
    let f = fixture();
    match method {
        "hello" => Ok(json!({
            "protocol": 3,
            "version": fs::read_to_string("version").map_or("1.0.0".into(), |v| v.trim().to_owned()),
            "roles": ["store"],
            "features": f["features"],
            "store": {"name": f["name"], "capabilities": f["capabilities"], "cloud": f["cloud"]},
        })),
        "account.get" => io.account(),
        "account.sign_in_step" => {
            let input = &p["input"];
            match input["input"].as_str().unwrap_or("") {
                "start" => {
                    *asked = true;
                    Ok(json!({"step": "password", "username": null}))
                }
                "cancel" => {
                    *asked = false;
                    Ok(json!({"step": "done", "account": io.account()?}))
                }
                "password" if *asked => {
                    if input["password"] != f["password"] {
                        return Err(("signin-rejected", "Wrong password".into()));
                    }
                    io.host("secret.set", json!({"key": "token", "value": f["token"]}))?;
                    *asked = false;
                    Ok(json!({"step": "done", "account": io.account()?}))
                }
                _ => Err(("signin-out-of-order", "Start signing in first".into())),
            }
        }
        "account.sign_out" => {
            io.host("secret.set", json!({"key": "token", "value": null}))?;
            Ok(json!({}))
        }
        "page.describe" if p["game"].is_null() => Ok(json!({"sections": [{
            "id": "store", "surface": "panel", "title": "Store", "items": [{
                "id": "open", "kind": "button", "label": "Open Test Store", "launch": true,
                "remote": !Path::new("launcher-local").exists()}]}]})),
        "page.describe" => Ok(json!({"sections": []})),
        "store.library" => {
            if let Ok(mut calls) = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("library-calls")
            {
                let _ = writeln!(calls, "library");
            }
            Ok(
                json!({"games": f["games"].as_array().into_iter().flatten().map(store_game).collect::<Vec<_>>()}),
            )
        }
        "store.sync" => Ok(json!({})),
        "store.plan_install" => {
            let r = &p["request"];
            let g = game(r["game"].as_str().unwrap_or(""))?;
            let action = r["action"].as_str().unwrap_or("");
            if action == "download" && installed(&g).is_some() {
                return Err(("already-installed", "Installed already".into()));
            }
            if action != "download" && installed(&g).is_none() {
                return Err(("not-installed", "Not installed".into()));
            }
            let locations = match r["location"].as_str() {
                Some(l) => json!([{"path": l, "bytes": 1000}]),
                None => json!([]),
            };
            Ok(
                json!({"game": g["id"], "action": action, "title": g["title"], "locations": locations,
                "languages": [], "payload": {"game": g["id"]}}),
            )
        }
        "store.route_facts" => {
            let g = game(p["game"].as_str().unwrap_or(""))?;
            let blockers = if installed(&g).is_some() {
                json!([])
            } else {
                json!([{"code": "not-installed", "category": "storage", "message": "Install it first"}])
            };
            Ok(
                json!({"game": g["id"], "build": "1", "preferred": "default",
                "routes": [{"id": "default", "label": "Play", "blockers": blockers}]}),
            )
        }
        "store.readiness" => {
            let g = game(p["game"].as_str().unwrap_or(""))?;
            if p["route"] != "default" {
                return Err(("route-unknown", "No such route".into()));
            }
            // A check of its own, so a test sees this method was asked.
            let installed = installed(&g).is_some();
            let client = !Path::new("client-missing").exists();
            Ok(json!({"route": "default", "checks": [
                {"code": "not-installed", "passed": installed, "message": "Checked by the test store"},
                {"code": "client-required", "passed": client, "message": "Launcher checked by the test store"}]}))
        }
        "launch.plan" => {
            let _ = fs::write("launch-plan.json", p.to_string());
            if p["game"] == "" {
                if p["variant"] != "open" {
                    return Err(("invalid-params", "No such launch button".into()));
                }
                let cwd = std::env::current_dir().unwrap();
                return Ok(
                    json!({"argv": [std::env::current_exe().unwrap(), "--launcher"],
                    "cwd": cwd, "native_frames": false}),
                );
            }
            let g = game(p["game"].as_str().unwrap_or(""))?;
            if Path::new("client-missing").exists() {
                return Err(("client-required", "No launcher".into()));
            }
            let dir = installed(&g).ok_or(("not-installed", "Not installed".into()))?;
            let mut plan =
                json!({"argv": [dir.join("run.sh")], "cwd": dir, "native_frames": false});
            if let Some(compat) = g.get("compat") {
                plan["compat"] = json!({"kind": compat});
            }
            Ok(plan)
        }
        "job.plan" if p["job"] == "setup" => {
            // The shared environment `main` the host named in `hello`; mode `setup-outside`
            // asks to write a folder outside every root instead.
            let hello: Value =
                serde_json::from_str(&fs::read_to_string("hello.json").unwrap_or_default())
                    .unwrap_or_default();
            let target = if mode() == "setup-outside" {
                json!("/usr/share")
            } else {
                hello["environments"]["main"].clone()
            };
            let spec = target.as_str().unwrap_or("").to_owned();
            Ok(json!({
                "label": "Test setup",
                "steps": ["Install"],
                "argv": [std::env::current_exe().unwrap(), "--job", spec],
                "cwd": std::env::current_dir().unwrap(),
                "writable": [target],
                "admission": {},
                "compat": {"kind": "proton", "environment": "main"},
            }))
        }
        "job.plan" => {
            let params = &p["params"];
            let action = params["action"].as_str().unwrap_or("");
            let location = params["location"].as_str().unwrap_or("");
            let game = p["game"].as_str().unwrap_or("");
            let cwd = std::env::current_dir().unwrap();
            fs::create_dir_all("installed").unwrap();
            Ok(json!({
                "label": "Test store job",
                "steps": ["Downloading"],
                "argv": [std::env::current_exe().unwrap(), "--store-job", action, game, location],
                "cwd": cwd,
                "writable": [location, cwd.join("installed")],
                "admission": {},
                "cleanup": false,
            }))
        }
        _ => Err(("unsupported", format!("{method} is not answered"))),
    }
}

/// `--store-job <action> <game> <location>`: writes `<location>/<game>` and its marker.
fn job_worker() {
    let args: Vec<String> = std::env::args().collect();
    let (action, game, location) = (&args[2], &args[3], Path::new(&args[4]));
    let fd = std::env::var("MYGS_JOB_PROGRESS_FD")
        .unwrap()
        .parse()
        .unwrap();
    // The guardian gives the worker exclusive use of this inherited pipe end.
    let mut progress = unsafe { fs::File::from_raw_fd(fd) };
    let dir = location.join(game);
    let marker = Path::new("installed").join(game);
    writeln!(
        progress,
        r#"{{"step":0,"done":1,"total":4,"unit":"bytes"}}"#
    )
    .unwrap();
    match action.as_str() {
        "uninstall" => {
            let _ = fs::remove_dir_all(&dir);
            let _ = fs::remove_file(&marker);
        }
        _ => {
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("part"), b"half").unwrap();
            if mode() == "crash-mid-job" {
                std::thread::sleep(Duration::from_millis(50));
                std::process::exit(3);
            }
            fs::write(dir.join("run.sh"), b"#!/bin/sh\n").unwrap();
            fs::set_permissions(dir.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(&marker, dir.to_string_lossy().as_bytes()).unwrap();
        }
    }
    writeln!(progress, r#"{{"outcome":"completed"}}"#).unwrap();
}

/// `--job <environment root>`: the setup job. Writes the compatibility command it was given
/// to `<root>/setup-command`.
fn setup_worker() {
    let root = PathBuf::from(std::env::args().nth(2).unwrap());
    let fd = std::env::var("MYGS_JOB_PROGRESS_FD")
        .unwrap()
        .parse()
        .unwrap();
    let mut progress = unsafe { fs::File::from_raw_fd(fd) };
    let command = std::env::var("MYGS_COMPAT_COMMAND").unwrap_or_default();
    fs::write(root.join("setup-command"), command).unwrap();
    writeln!(progress, r#"{{"outcome":"completed"}}"#).unwrap();
}
