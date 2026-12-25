//! Reference MyGS adapter (protocol 2, or 3 with a `protocol` file), used by tests and as an
//! example for authors.
//!
//! Every request is handled on its own thread and replies are written under one stdout lock,
//! so they can come out of order. Every input file is read on every call.
//!
//! TEST-ONLY behaviours, not part of the protocol and not for authors to copy: the `pid` file
//! written at start; the `mode` file (`crash`, `slow`, `hello-hang`, `bad-protocol`,
//! `native-frames`, `stale-reply`, `ahead-reply`, `notify`, `page-hang`, `crash-once`,
//! `flood-host-calls`, `jobs`, `asks`, `asks-silent`,
//! `asks-crash`; any other
//! text is no mode); the `leave-behind` file (a child outlives an `asks-*` adapter); the `starts` file (one line per start); the `version`, `roles`, `features` and `protocol` files; the `env`, `sleep` and `emit` methods;
//! `hello-params.json`, `last-plan-params.json`, `last-describe-params.json` (a game page's), `session-calls.jsonl`, `action-calls.jsonl`,
//! `input-checks.jsonl`, `update-checks.jsonl` and `job-finished.jsonl`; the `input-state` answer
//! of `inputs.check`; the `update-version` answer of `updates.check`; `versions.json`;
//! `mods.json`;
//! the silent `test.silent` action; the `page.json` page
//! patch; the `settings-error` file (its text is the error of every `values.set`); the
//! `plan.json` override merged into the `launch.plan` result; and the state files
//! `cheats/<game>.json`, `remote/<game>.json`, `content/<game>.json` and `trophies/<game>.json`
//! behind the cheats, content and trophies items.
use mygs_extension::frame::{read_blocking, write_blocking};
use mygs_page::Description;
use mygs_page::validate::value_items;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Stdout, Write};
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Out = Arc<Mutex<Stdout>>;
type Store = Arc<Mutex<BTreeMap<String, BTreeMap<String, Value>>>>;
/// A reply that is an error: code and message.
type Failure = (&'static str, String);

fn send(out: &Out, v: &Value) {
    let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
    write_blocking(&mut *o, v).unwrap();
}

fn mode() -> String {
    std::fs::read_to_string("mode")
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn read_json(path: &str) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--job-fixture") {
        job_worker();
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--play") {
        return;
    }
    // Lets tests find this process by pid and check it is gone after a kill.
    let _ = std::fs::write("pid", std::process::id().to_string());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("starts")
    {
        let _ = writeln!(f, "{}", std::process::id());
    }
    if mode() == "hello-hang" {
        // Never reads its input; a test only needs this process to exist and then to be gone
        // once the caller gives up on it.
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    if mode() == "flood-host-calls" {
        // Calls the host without end and never reads a reply.
        let mut out = std::io::stdout().lock();
        for id in 1u64.. {
            let call = json!({"id": id, "method": "secret.get", "params": {"key": "k"}});
            if write_blocking(&mut out, &call).is_err() {
                return;
            }
        }
    }
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    let store: Store = Arc::default();
    let mut input = std::io::stdin().lock();
    while let Ok(request) = read_blocking(&mut input) {
        // A message without a method is the host's reply to one of our host calls.
        if request.get("method").is_none() {
            let waiter = request["id"]
                .as_u64()
                .and_then(|id| lock(&HOST_CALLS).remove(&id));
            if let Some(tx) = waiter {
                let _ = tx.send(request);
            }
            continue;
        }
        let (out, store) = (out.clone(), store.clone());
        std::thread::spawn(move || {
            let id = request["id"].clone();
            let reply = match handle(&request, &out, &store) {
                Ok(result) => json!({"id": id, "result": result}),
                Err((code, message)) => {
                    json!({"id": id, "error": {"code": code, "message": message}})
                }
            };
            send(&out, &reply);
            if request["method"] == "hello" && mode() == "notify" {
                send(&out, &json!({"method": "library.changed", "params": {}}));
            }
            // Test-only: an event after the reply.
            if request["method"] == "emit"
                && let Some(ms) = request["params"]["delay_ms"].as_u64()
            {
                std::thread::sleep(Duration::from_millis(ms));
                send(&out, &request["params"]["event"]);
            }
        });
    }
}

type Waiters = Mutex<BTreeMap<u64, std::sync::mpsc::Sender<Value>>>;
/// Host calls waiting for the host's reply, by our own request id.
static HOST_CALLS: Waiters = Mutex::new(BTreeMap::new());
static NEXT_HOST_CALL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// An adapter-to-host call (`secret.get`, `secret.set`): a request with our own id on stdout,
/// answered on stdin.
fn host_call(out: &Out, method: &str, params: &Value) -> Result<Value, Failure> {
    let id = NEXT_HOST_CALL.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = std::sync::mpsc::channel();
    lock(&HOST_CALLS).insert(id, tx);
    send(out, &json!({"id": id, "method": method, "params": params}));
    let reply = rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| ("host-call", "the host did not answer".to_string()))?;
    match reply.get("error") {
        Some(e) => Err(("host-call", e.to_string())),
        None => Ok(reply["result"].clone()),
    }
}

fn handle(request: &Value, out: &Out, store: &Store) -> Result<Value, Failure> {
    let params = &request["params"];
    let current = mode();
    let method = request["method"].as_str().unwrap_or("");
    // Test-only: the first read or job plan kills the process; later ones answer.
    if current == "crash-once"
        && matches!(method, "library.list" | "job.plan")
        && std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open("crashed")
            .is_ok()
    {
        std::process::exit(3);
    }
    match method {
        "host.call" => host_call(
            out,
            params["method"].as_str().unwrap_or(""),
            &params["params"],
        ),
        "hello" => {
            // Test-only: what the host advertised, for the tests to read.
            let _ = std::fs::write("hello-params.json", params.to_string());
            let version = std::fs::read_to_string("version")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let list = |file: &str, default: Value| {
                read_json(file).filter(Value::is_array).unwrap_or(default)
            };
            let mut features = list(
                "features",
                json!(["library", "page", "values", "actions", "metrics"]),
            );
            if current == "native-frames" {
                features
                    .as_array_mut()
                    .unwrap()
                    .push(json!("native_frames"));
            }
            if current == "jobs" || current.starts_with("asks") {
                features.as_array_mut().unwrap().push(json!("jobs"));
            }
            if current.starts_with("asks") {
                features.as_array_mut().unwrap().push(json!("asks"));
            }
            Ok(json!({
                "protocol": if current == "bad-protocol" { 1 } else { read_json("protocol").and_then(|p| p.as_u64()).unwrap_or(2) },
                "version": version.unwrap_or_else(|| "0.1.0".to_string()),
                "roles": list("roles", json!(["emulator"])),
                "features": features,
                "controllers": [{"kind": "generic"}],
                "metrics": [{"key": "game_fps", "label": "Game FPS", "unit": "fps", "type": "number", "min_interval_ms": 250}]
            }))
        }
        // Test-only: so tests can assert the adapter's environment was cleared.
        "env" => Ok(json!(std::env::vars().map(|(k, _)| k).collect::<Vec<_>>())),
        "sleep" => {
            std::thread::sleep(Duration::from_millis(params["ms"].as_u64().unwrap_or(0)));
            Ok(json!({}))
        }
        "emit" => {
            if params["delay_ms"].is_null() {
                for _ in 0..params["repeat"].as_u64().unwrap_or(1) {
                    send(out, &params["event"]);
                }
            }
            Ok(json!({}))
        }
        "library.list" => {
            if current == "crash" {
                std::process::exit(3);
            }
            if current == "slow" {
                std::thread::sleep(Duration::from_secs(5));
            }
            Ok(json!({"games": games()}))
        }
        "page.describe" => {
            // Test-only: a reply to an earlier call (or to a later one) sent first.
            let n = request["id"].as_u64().unwrap_or(0);
            if current == "stale-reply" {
                send(
                    out,
                    &json!({"id": n.saturating_sub(1), "result": {"sections": []}}),
                );
            }
            if current == "ahead-reply" {
                send(out, &json!({"id": n + 5, "result": {"sections": []}}));
            }
            while mode() == "page-hang" {
                std::thread::sleep(Duration::from_millis(50));
            }
            let game = params["game"].as_str();
            if game.is_some() {
                let _ = std::fs::write("last-describe-params.json", params.to_string());
            }
            let mut description = json!({"sections": page(game)?});
            let file = match game {
                Some(game) => format!("standard/{game}.json"),
                None => "standard/defaults.json".into(),
            };
            if let Some(standard) = read_json(&file) {
                description["standard"] = standard;
            }
            Ok(description)
        }
        "job.plan" if matches!(current.as_str(), "jobs" | "asks") => job_plan(params),
        "ask.describe" => {
            append("ask-calls.jsonl", params);
            if current == "asks-crash" || current == "asks-silent" {
                // As an adapter that handles one request at a time: nothing else is answered.
                let _stuck = store.lock();
                let _out = out.lock();
                if std::path::Path::new("leave-behind").exists() {
                    // It outlives the adapter and keeps its output open.
                    let mut left = std::process::Command::new("sleep");
                    drop(left.arg("5").process_group(0).spawn().unwrap());
                }
                std::fs::write("holding", b"").unwrap();
                if current == "asks-silent" {
                    std::thread::sleep(Duration::from_secs(60));
                }
                while std::path::Path::new("crash-later").exists() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::process::exit(3);
            }
            // Remembered: the player said no twice.
            if std::path::Path::new("asks-no").exists() {
                return Ok(json!({}));
            }
            Ok(
                json!({"question": read_json("ask.json").unwrap_or_else(|| json!({
                "id": "extra-files", "title": "Download extra files?", "choices": [
                    {"id": "no", "label": "No", "role": "safe", "default": true},
                    {"id": "yes", "label": "Yes", "starts_job": true}]}))}),
            )
        }
        "ask.answer" => {
            append("ask-calls.jsonl", params);
            // Test-only: the `ask-answer.json` file is the reply.
            if let Some(reply) = read_json("ask-answer.json") {
                return Ok(reply);
            }
            Ok(match params["choice"].as_str() {
                Some("yes" | "download") => json!({"job": "cheats.build"}),
                Some("no") => json!({"question": {
                    "id": "extra-files-sure", "title": "Are you sure?", "choices": [
                        {"id": "dont", "label": "Don't download", "role": "safe", "default": true},
                        {"id": "download", "label": "Download", "starts_job": true}]}}),
                _ => {
                    let _ = std::fs::write("asks-no", "");
                    json!({})
                }
            })
        }
        // Test-only: every call is recorded; the `input-state` file is the answer (default ok).
        "inputs.check" => {
            append("input-checks.jsonl", params);
            let state = std::fs::read_to_string("input-state")
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "ok".into());
            Ok(json!({"id": params["id"], "state": state, "version": "1.0"}))
        }
        // Test-only: every check is recorded; the `update-version` file is the newest version.
        "updates.check" => {
            append("update-checks.jsonl", params);
            let version = std::fs::read_to_string("update-version")
                .ok()
                .map(|s| s.trim().to_string());
            Ok(json!({"version": version}))
        }
        // Test-only: the `versions.json` file; `versions-next.json` replaces it after this answer.
        "versions.list" => {
            let listed = read_json("versions.json").unwrap_or(json!([]));
            let _ = std::fs::rename("versions-next.json", "versions.json");
            Ok(listed)
        }
        // Test-only: the `mods.json` file.
        "mods.list" => Ok(read_json("mods.json").unwrap_or(json!([]))),
        "job.finished" => {
            append("job-finished.jsonl", params);
            Ok(json!({}))
        }
        m @ ("values.get" | "values.set") => {
            let (key, page) = match (params["scope"].as_str(), params["game"].as_str()) {
                (Some("machine"), _) => ("machine".to_string(), describe(None)?),
                (Some("game"), Some(game)) => (format!("game:{game}"), describe(Some(game))?),
                _ => {
                    return Err((
                        "invalid-params",
                        "scope must be machine, or game with a game.".into(),
                    ));
                }
            };
            let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
            if m == "values.set" {
                // Test-only: a forced validation error.
                if let Ok(message) = std::fs::read_to_string("settings-error") {
                    return Err(("invalid-params", message.trim().to_string()));
                }
                let values = params["values"]
                    .as_object()
                    .ok_or(("invalid-params", "values is required.".to_string()))?;
                // Check every value against the page before storing any.
                for (k, v) in values {
                    let item = value_items(&page).find(|i| i.id == *k);
                    if item.is_none_or(|i| !v.is_null() && !mygs_page::value::holds(i, v)) {
                        return Err(("invalid-params", format!("Invalid value for {k}.")));
                    }
                }
                let at = store.entry(key.clone()).or_default();
                for (k, v) in values {
                    if v.is_null() {
                        at.remove(k);
                    } else {
                        at.insert(k.clone(), v.clone());
                    }
                }
            }
            Ok(json!({"values": store.get(&key).cloned().unwrap_or_default()}))
        }
        "action.run" => run_action(params),
        "launch.plan" => {
            // Test-only: the params are recorded and an optional `plan.json` overrides fields.
            let _ = std::fs::write("last-plan-params.json", params.to_string());
            let program = if current == "generated-launch" {
                std::env::current_dir().unwrap().join("generated/fixture")
            } else {
                std::env::current_exe().unwrap()
            };
            let mut argv = vec![json!(program), json!("--play"), params["game"].clone()];
            if let Some(variant) = params["variant"].as_str() {
                argv.extend([json!("--variant"), json!(variant)]);
            }
            let mut plan = json!({
                "argv": argv,
                "cwd": std::env::current_dir().unwrap(),
                "controllers": ["generic"],
                "applied": {"display.resolution": "256x240"}
            });
            if let Some(Value::Object(extra)) = read_json("plan.json") {
                plan.as_object_mut().unwrap().extend(extra);
            }
            Ok(plan)
        }
        m @ ("session.started" | "session.ended") => {
            use std::io::Write;
            let line = json!({"method": m, "params": params}).to_string() + "\n";
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("session-calls.jsonl")
                .unwrap();
            f.write_all(line.as_bytes()).unwrap();
            Ok(json!({}))
        }
        other => Err(("unknown-method", format!("unknown method {other}"))),
    }
}

/// The sections of the extension page (`None`) or of a game's page, with `page.json` applied.
fn page(game: Option<&str>) -> Result<Vec<Value>, Failure> {
    let mut sections = match game {
        None => vec![
            json!({"id": "test.general", "surface": "panel", "title": "General", "items": [
                {"id": "folders", "kind": "list", "entry": "path", "label": "Game folders", "scope": "machine"},
                {"id": "speed", "kind": "number", "min": 1, "max": 4, "label": "Speed", "scope": "device", "default": 1},
                {"id": "volume", "kind": "number", "min": 0, "max": 100, "label": "Volume", "scope": "device", "default": 50}
            ]}),
        ],
        Some(game) => {
            if game.is_empty()
                || game.contains('/')
                || !std::path::Path::new(&format!("games/{game}.rom")).exists()
            {
                return Err(("not-found", "No such game.".into()));
            }
            let file = |dir: &str| read_json(&format!("{dir}/{game}.json")).unwrap_or(json!([]));
            vec![
                json!({"id": "test.settings", "surface": "panel", "tab": "source", "title": "Settings", "items": [
                    {"id": "speed", "kind": "number", "min": 1, "max": 4, "label": "Speed", "scope": "game_on_device", "default": 1},
                    {"id": "region", "kind": "choice", "label": "Region", "scope": "game", "default": "eu",
                     "options": [{"value": "eu", "label": "Europe"}, {"value": "us", "label": "United States"}]},
                    {"id": "roms", "kind": "path", "nullable": true, "label": "ROM folder", "scope": "game_on_device"}
                ]}),
                json!({"id": "test.cheats", "surface": "panel", "tab": "source", "title": "Cheats", "items": [
                    {"id": "cheats", "kind": "toggle_list", "alias": "cheats", "label": "Cheats", "scope": "game", "default": [], "entries": file("cheats")},
                    {"id": "cheats.fetch", "kind": "button", "alias": "cheats_fetch", "label": "Fetch cheats", "confirm": "Download the cheat file for this game?"},
                    {"id": "cheats.build", "kind": "button", "label": "Build cheats", "job": true},
                    {"id": "cheats.progress", "kind": "progress", "label": "Build cheats", "job": "cheats.build"}
                ]}),
                json!({"id": "test.content", "surface": "panel", "tab": "about", "title": "Additional content", "items": [
                    {"id": "content", "kind": "rows", "alias": "content", "label": "Additional content", "rows": file("content"),
                     "folder": std::env::current_dir().unwrap().join("addons")}
                ]}),
                json!({"id": "test.trophies", "surface": "banner", "title": "Trophies", "items": [
                    {"id": "trophies", "kind": "cards", "alias": "trophies", "label": "Trophies", "cards": file("trophies")}
                ]}),
                json!({"id": "test.variants", "surface": "menu", "items": [
                    {"id": "launch.cheats", "kind": "button", "label": "Launch with cheats", "launch": true, "icon": "icons/cheats.svg"}
                ]}),
            ]
        }
    };
    if game.is_none() {
        sections.push(
            json!({"id": "test.jobs", "surface": "panel", "title": "Jobs", "items": [
                {"id": "tools.build", "kind": "button", "label": "Build tools", "job": true}
            ]}),
        );
    }
    // Test-only: remove sections, then append others as written (duplicates kept).
    if let Some(patch) = read_json("page.json") {
        let gone: Vec<&str> = patch["remove"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        sections.retain(|s| !gone.iter().any(|g| s["id"] == *g));
        sections.extend(patch["sections"].as_array().cloned().unwrap_or_default());
        // Items named here are set `remote: true` in place, entries and aliases kept.
        let remote = patch["remote"].as_array().cloned().unwrap_or_default();
        for item in sections
            .iter_mut()
            .filter_map(|s| s["items"].as_array_mut())
            .flatten()
            .filter(|i| remote.contains(&i["id"]))
        {
            item["remote"] = json!(true);
        }
    }
    Ok(sections)
}

fn append(file: &str, line: &Value) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(file)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn job_plan(params: &Value) -> Result<Value, Failure> {
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open("job-plans.jsonl")
        .unwrap();
    writeln!(log, "{params}").unwrap();
    let config = read_json("job-config.json").unwrap_or_default();
    if config["fail_plan"] == true {
        let path = std::env::current_dir().unwrap().join("private");
        return Err(("failed", format!("Cannot write {}", path.display())));
    }
    let cleanup = params["cleanup"] == true;
    // Protocol 3: the folder MyGS gave the job is its writable folder and the worker's last arg.
    let location = params["params"]["location"].clone();
    let mut argv = vec![
        json!(std::env::current_exe().unwrap()),
        json!("--job-fixture"),
        json!(if cleanup {
            "cleanup"
        } else {
            config["worker"].as_str().unwrap_or("wait")
        }),
        json!(params["game"].as_str().unwrap_or("")),
    ];
    if location.is_string() {
        argv.push(location.clone());
    }
    let mut plan = json!({
        "label": "Build fixture",
        "steps": ["Checking", "Writing"],
        "argv": argv,
        "cwd": std::env::current_dir().unwrap(),
        "admission": if cleanup { json!({}) } else { config.get("admission").cloned().unwrap_or(json!({})) },
        "changes_software": if cleanup { config["cleanup_worker"] == "generate" } else { config["changes_software"] == true },
        "resumable": !cleanup && config["resumable"] == true,
        "cleanup": !cleanup && config["cleanup"] == true,
    });
    if location.is_string() {
        plan["writable"] = json!([location]);
    }
    if let Some(space) = config.get("space") {
        plan["space"] = space.clone();
    }
    Ok(plan)
}

fn job_worker() {
    use std::fs;
    static TERM: AtomicBool = AtomicBool::new(false);
    extern "C" fn term(_: libc::c_int) {
        TERM.store(true, Ordering::Relaxed);
    }
    let mode = std::env::args().nth(2).unwrap();
    let id = std::env::var("MYGS_JOB_ID").unwrap();
    let fd = std::env::var("MYGS_JOB_PROGRESS_FD")
        .unwrap()
        .parse()
        .unwrap();
    // The guardian gives the fixture exclusive use of this inherited pipe end.
    let mut progress = unsafe { fs::File::from_raw_fd(fd) };
    if mode == "cleanup" {
        let worker = fs::read_to_string(format!("worker-{id}"))
            .unwrap()
            .parse()
            .unwrap();
        // This PID belongs to the job fixture and is only probed, never signalled.
        let alive = unsafe { libc::kill(worker, 0) } == 0;
        let mut log = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open("cleanups")
            .unwrap();
        writeln!(log, "{id} {alive}").unwrap();
        fs::write("cleanup-pid", std::process::id().to_string()).unwrap();
        writeln!(progress, r#"{{"step":0,"done":99,"total":100}}"#).unwrap();
        match read_json("job-config.json").unwrap_or_default()["cleanup_worker"].as_str() {
            Some("fail") => writeln!(
                progress,
                r#"{{"error":{{"category":"integrity","message":"Fixture cleanup failed."}}}}"#
            )
            .unwrap(),
            Some("timeout") => {
                unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
                std::thread::sleep(Duration::from_secs(90));
            }
            Some("generate") => {
                let path = format!("generated/cleanup-{id}");
                fs::write(&path, b"cleanup fixture").unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
                writeln!(progress, r#"{{"outcome":"completed"}}"#).unwrap();
            }
            _ => writeln!(progress, r#"{{"outcome":"completed"}}"#).unwrap(),
        }
        return;
    }
    if mode == "teardown" {
        unsafe { libc::signal(libc::SIGTERM, term as *const () as libc::sighandler_t) };
    }
    let mut starts = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open("worker-starts")
        .unwrap();
    writeln!(starts, "{id}").unwrap();
    fs::write(format!("worker-{id}"), std::process::id().to_string()).unwrap();
    writeln!(
        progress,
        r#"{{"step":1,"done":12,"total":40,"unit":"files"}}"#
    )
    .unwrap();
    if mode == "complete-on-release" {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !std::path::Path::new("worker-release").exists() {
            if std::time::Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        writeln!(progress, r#"{{"outcome":"completed"}}"#).unwrap();
        return;
    }
    if mode == "generate" || mode == "generate-wait" {
        fs::create_dir_all("generated").unwrap();
        let path = format!("generated/{id}");
        fs::write(&path, b"job fixture").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Test-only: the job installs its game, so library.list reports it installed.
    if mode == "install" {
        let game = std::env::args().nth(3).unwrap();
        fs::write(format!("games/{game}.json"), r#"{"installed":true}"#).unwrap();
    }
    // Test-only: a build writes its executable into the folder MyGS gave it.
    if mode == "build" {
        let dir = std::path::PathBuf::from(std::env::args().nth(4).unwrap()).join("bin");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("game"), b"built game").unwrap();
        fs::set_permissions(dir.join("game"), fs::Permissions::from_mode(0o700)).unwrap();
    }
    if mode == "generate" || mode == "complete" || mode == "install" || mode == "build" {
        writeln!(progress, r#"{{"outcome":"completed"}}"#).unwrap();
    } else if mode == "fail" {
        writeln!(
            progress,
            r#"{{"error":{{"category":"integrity","message":"Fixture failure."}}}}"#
        )
        .unwrap();
    } else {
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        while std::time::Instant::now() < deadline {
            if mode == "teardown" && TERM.load(Ordering::Relaxed) {
                fs::write("worker-stopping", b"").unwrap();
                if std::path::Path::new("worker-release").exists() {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

/// The page as a description, to look items up by id.
fn describe(game: Option<&str>) -> Result<Description, Failure> {
    serde_json::from_value(json!({"sections": page(game)?}))
        .map_err(|e| ("failed", format!("The test page does not parse: {e}")))
}

/// Test-only action state, kept in files of the data folder.
fn run_action(params: &Value) -> Result<Value, Failure> {
    use std::io::Write;

    if let Ok(mut calls) = std::fs::OpenOptions::new()
        .append(true)
        .open("action-calls.jsonl")
    {
        writeln!(calls, "{params}").map_err(|_| ("failed", "Cannot record the action.".into()))?;
    }
    let game = params["game"]
        .as_str()
        .filter(|g| !g.is_empty() && !g.contains('/'))
        .ok_or(("invalid-params", "game is required.".to_string()))?;
    match params["item"].as_str().unwrap_or("") {
        "test.silent" => Ok(json!({})),
        "cheats.fetch" => {
            let fail = |m: &str| ("failed", m.to_string());
            let text = std::fs::read_to_string(format!("remote/{game}.json"))
                .map_err(|_| fail("No cheat file is available for this game."))?;
            let _ = std::fs::create_dir_all("cheats");
            std::fs::write(format!("cheats/{game}.json"), text)
                .map_err(|_| fail("Cannot save the cheat file."))?;
            Ok(json!({"message": "Installed cheats."}))
        }
        other => Err(("not-found", format!("Unknown item {other}."))),
    }
}

fn games() -> Vec<Value> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("games") else {
        return out;
    };
    let mut paths: Vec<_> = dir.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "rom"))
    {
        let stem = p.file_stem().unwrap().to_string_lossy().to_string();
        let hash: String = Sha256::digest(std::fs::read(&p).unwrap())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut entry = json!({
            "id": stem, "title": stem, "platform": "test", "installed": true,
            "identity": {"scheme": "rom-sha256", "value": hash}
        });
        // Optional `<stem>.json` next to the ROM overrides entry fields (platform, art, ...).
        if let Some(Value::Object(extra)) = read_json(&p.with_extension("json").to_string_lossy()) {
            entry.as_object_mut().unwrap().extend(extra);
        }
        out.push(entry);
    }
    out
}
