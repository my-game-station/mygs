//! Refusals as the host writes them, through the real bridge and a socket, to the state the
//! screens draw. The other tests hand the screens a reply; these prove the bridge gives it.
use super::*;
use crate::state::settings_pages::Then as PageThen;
use std::io::{BufRead, Write};
use std::os::unix::fs::PermissionsExt;

const CHILD: &str = "MYGS_TEST_BRIDGE_CHILD";

/// Runs the calling test in a process of its own, whose environment names the sockets; true
/// there.
pub(crate) fn in_own_process() -> bool {
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let name = std::thread::current().name().unwrap().to_owned();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name])
        .env(CHILD, "1")
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env_remove("MYGS_INSTANCE")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
    false
}

/// A host on this process's own socket of this name; each answer is a status and a body.
pub(crate) fn host_socket(
    name: &str,
    mut answer: impl FnMut(Value) -> (u16, Value) + Send + 'static,
) {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap();
    let dir =
        std::path::Path::new(&runtime).join(mygs_bridge::instance().unwrap().daemon_directory);
    std::fs::create_dir_all(&dir).unwrap();
    let mode = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(&dir, 0o700);
    let path = dir.join(name);
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    mode(&path, 0o600);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut line = String::new();
            std::io::BufReader::new(&stream)
                .read_line(&mut line)
                .unwrap();
            let (status, body) = answer(serde_json::from_str(&line).unwrap());
            let body = body.to_string();
            let header =
                json!({"status": status, "content_type": "application/json", "length": body.len()});
            write!(stream, "{header}\n{body}").unwrap();
        }
    });
}

fn says(app: &App, words: &str) -> bool {
    crate::accessibility::tests::labels(app)
        .iter()
        .any(|w| w == words)
}

/// The host's own sentence, which no screen shows.
const MOVED: &str = "The repository changed since it was inspected. Inspect it again.";

fn moved_install() -> Value {
    crate::state::ext_store::install_request(&json!({
        "url": "https://example.org/o/port", "agreed": "moved"}))
}

/// What was agreed, and which release to read, reach the host whole.
#[test]
fn the_shown_release_reaches_the_host_through_the_real_bridge() {
    if !in_own_process() {
        return;
    }
    let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let hears = heard.clone();
    host_socket("control.sock", move |request| {
        hears.lock().unwrap().push(request);
        (200, json!({"ok": true, "job_id": "j"}))
    });
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let last = |op: &str, payload: Value| {
        let sent = mygs_bridge::bridge::dispatch_typed(op.to_owned(), payload);
        tokio.block_on(sent).unwrap();
        heard.lock().unwrap().last().unwrap().clone()
    };
    let url = "https://example.org/o/port";
    for (of, tag) in [
        (json!({"url": url}), json!(null)),
        (json!({"url": url, "tag": "beta.1"}), json!("beta.1")),
        (json!({"id": "port", "tag": "beta.1"}), json!("beta.1")),
    ] {
        let mut app = App::default();
        drop(versions::inspect(&mut app, of.clone()));
        let (op, payload) = dialogs::SENT.with(|sent| sent.borrow().last().cloned().unwrap());
        let heard = last(op, payload);
        assert_eq!(heard["test_releases"], true);
        assert_eq!((&heard["url"], &heard["id"]), (&of["url"], &of["id"]));
        assert_eq!(heard["tag"], tag);
    }
    let store = json!({"repository": "github.com/o/r", "testReleases": true});
    let heard_store = last("extensions.store.inspect", store);
    assert_eq!(heard_store["test_releases"], true);
    let agreed = json!({"any": [1, null]});
    let summary = json!({"url": url, "agreed": agreed});
    let mut install = crate::state::ext_store::install_request(&summary);
    assert_eq!(
        last("extensions.install", install.clone())["agreed"],
        agreed
    );
    install["accept_file"] = json!("a".repeat(64));
    assert_eq!(last("extensions.install", install)["agreed"], agreed);
    let release = json!({"hostId": "local", "url": url, "tag": "beta.1", "agreed": agreed,
        "confirmRunsAsUser": true});
    let heard = last("extensions.install_release", release);
    assert_eq!(
        (&heard["agreed"], &heard["tag"]),
        (&agreed, &json!("beta.1"))
    );
    assert!(heard.get("channel").is_none());
}

#[test]
fn refusals_reach_the_screens_through_the_real_bridge() {
    if !in_own_process() {
        return;
    }
    let source = json!({"id": "ab12", "url": "https://example.org/index.json", "name": "RecompGS",
        "publisher": "MyGS", "fingerprint": "3f1c", "certified": true, "accepted": true,
        "broken": null, "refreshed_unix": 1, "count": 30});
    let changed = crate::state::recomp_changes::tests::reply();
    let waiting = changed.clone();
    let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let hears = heard.clone();
    let mut pages = settings::testing::Host::default();
    let mut answer = move |request: Value| match request["type"].as_str().unwrap() {
        "extensions.sources.add" => {
            json!({"ok": false, "code": "source-exists", "error": "source-exists"})
        }
        "extensions.sources.remove" => {
            json!({"ok": false, "code": "source-has-installed", "error": "source-has-installed",
                   "installed": [{"id": "longshot", "name": "Longshot"}]})
        }
        "extensions.store.choose" => {
            json!({"ok": false, "code": "source-unknown", "error": "source-unknown"})
        }
        "extensions.install" if request["agreed"] == "moved" => {
            json!({"ok": false, "message": MOVED, "error": {"category": "conflict",
                   "code": "release-changed", "message": MOVED}})
        }
        "extensions.install" => {
            hears.lock().unwrap().push(request);
            waiting.clone()
        }
        "jobs.list" => json!({"summary": {}, "jobs": [{"id": "j", "kind": "extension-install",
            "phase": {"state": "needs_owner"}, "last_error_code": "recomp-file-changed",
            "changes": waiting["changes"], "payload": {}}]}),
        "jobs.resume" => {
            hears.lock().unwrap().push(request);
            json!({"ok": true})
        }
        op => pages.answer(&Request {
            op: if op == "settings.page.get" {
                "settings.page.get"
            } else {
                "settings.page.set"
            },
            payload: request.clone(),
            then: Then::Changes,
        }),
    };
    host_socket("control.sock", move |request| (200, answer(request)));
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let call = |op: &str, payload: Value| {
        tokio.block_on(mygs_bridge::bridge::dispatch_typed(op.to_owned(), payload))
    };
    let mut app = App::default();
    app.window_size = iced::Size::new(1280., 820.);
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"language": "en"}, "profiles": [], "localAvailable": true,
    }))));
    let _ = app.update(Message::Open(Section::Settings));

    // Adding a source that exists says so.
    let _ = choose(&mut app, "Extensions");
    let listed = json!({"ok": true, "sources": [source]});
    let page = |app: &mut App, then, reply| {
        let _ = app.update(Message::Settings(Msg::Reply(Then::Page(then), reply)));
    };
    page(&mut app, PageThen::Loaded("Sources"), Ok(listed));
    let _ = app.update(Message::Settings(Msg::Press(pages::key("xsrc:add"))));
    let refused = call(
        "extensions.sources.add",
        json!({"url": "https://example.org/index.json"}),
    );
    let epoch = app.settings_page.dialog_epoch;
    let add = Msg::Dialog(epoch, "extensions.sources.add", refused);
    let _ = app.update(Message::Settings(add));
    let words = i18n::t(app.language, "extstore.error.source-exists");
    assert!(says(&app, &words), "{words}");
    let _ = app.update(Message::Pad("back", "xbox"));

    // Removing one with installed extensions asks which.
    let _ = app.update(Message::Settings(Msg::Press(pages::key("xsrc:end:ab12"))));
    let refused = call("extensions.sources.remove", json!({"source": "ab12"}));
    page(&mut app, PageThen::ExtSourceRemoved, refused);
    assert!(says(&app, "Remove RecompGS?") && says(&app, "Longshot"));
    let _ = app.update(Message::Pad("back", "xbox"));

    // The Store's own refusals keep their code.
    let payload = json!({"repository": "github.com/o/r", "source": "ab12"});
    let refused = call("extensions.store.choose", payload);
    let code = crate::state::ext_store::refusal(&refused);
    assert_eq!(code.as_deref(), Some("source-unknown"));

    // A value the host refuses names its range, and nothing is left unsaved.
    let _ = choose(&mut app, "Hosting");
    settle_with(&mut app, |r| call(r.op, r.payload.clone()));
    let port = "hosting.port";
    let _ = change(&mut app, port, json!(70000));
    settle_with(&mut app, |r| call(r.op, r.payload.clone()));
    let error = app
        .settings_page
        .errors
        .get(port)
        .cloned()
        .unwrap_or_default();
    assert!(error.starts_with("Use "), "{error}");
    assert!(
        tokio.block_on(app.settings_page.saves.flush()),
        "exit asks nothing"
    );

    // A page that changed first: the write goes again and lands.
    let mut stale = true;
    let _ = change(&mut app, "hosting.keep_awake", json!(false));
    settle_with(&mut app, |r| {
        let mut payload = r.payload.clone();
        if r.op == "settings.page.set" && std::mem::take(&mut stale) {
            payload["revision"] = json!("old");
        }
        call(r.op, payload)
    });
    let row = app.settings_page.find("hosting.keep_awake", &app.settings);
    assert_eq!(row.unwrap().value, false);
    assert!(!app.settings_page.errors.contains_key("hosting.keep_awake"));

    // A changed recomp's list comes whole, for an install and for a waiting job, and the yes
    // goes back as the hash shown.
    let hash = &changed["changes"]["file"];
    let ask = |ask, raw: &Value| {
        let changes = crate::state::recomp_changes::Changes::read(&raw["changes"]).unwrap();
        crate::state::recomp_changes::Question::new(ask, "Port", &changes, app.language)
    };
    use crate::state::recomp_changes::Ask;
    let payload = json!({"hostId": "local", "url": "https://example.org/o/port", "agreed": "c",
        "confirmRunsAsUser": true});
    let refused = call("extensions.install", payload.clone()).unwrap();
    let question = ask(Ask::Install(payload), &refused);
    assert_eq!(question.rows.len(), 6);
    let _ = call("extensions.install", question.accepted().unwrap());
    let mut downloads = crate::state::downloads::Downloads::default();
    let listed = crate::state::downloads::Then::Listed("local".into());
    let _ = downloads.reply(listed, call("jobs.list", json!({})), &["local".into()]);
    let (_, changes) = downloads.changes("local:j").unwrap();
    for request in downloads.accept("local:j", &changes.file) {
        call(request.op, request.payload).unwrap();
    }
    // A release that changed keeps its code through the bridge, for the pasted address and the
    // Store: both read it again instead of installing.
    let moved = || call("extensions.install", moved_install());
    dialogs::open(&mut app, versions::ADD, dialogs::CANCEL);
    app.settings_page.installing = Some(("Port".into(), moved_install()));
    let epoch = app.settings_page.dialog_epoch;
    let _ = app.update(Message::Settings(Msg::Dialog(
        epoch,
        "extensions.install",
        moved(),
    )));
    let words = i18n::t(app.language, "extstore.error.release-changed");
    assert!(says(&app, &words) && !says(&app, MOVED), "{words}");
    let sent = dialogs::SENT.with(|sent| sent.borrow().last().cloned());
    assert_eq!(sent.unwrap().0, "extensions.inspect");
    assert_eq!(
        crate::state::ext_store::refusal(&moved()).as_deref(),
        Some("release-changed")
    );
    let heard = heard.lock().unwrap();
    assert_eq!(heard.len(), 3);
    assert!(heard[0].get("accept_file").is_none());
    assert_eq!(heard[1]["accept_file"], *hash);
    assert_eq!(heard[2]["accept_file"], *hash);
    assert_eq!(heard[2]["id"], "j");
}
