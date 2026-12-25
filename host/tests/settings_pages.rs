//! MyGS's own Settings served as pages (host-described UI stage 1, Task 6) through a running
//! host with temporary profiles only (`hermetic_home`).
use mygs_host::host_daemon::{self, Options, supervise::Timing, wire};
use mygs_page::{Description, Item, Kind};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

mod support;
use support::library_fixture::*;

const PHONE: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

struct Host {
    f: Fixture,
    profile: PathBuf,
    runtime: PathBuf,
    task: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
}

impl Host {
    fn socket(&self, name: &str) -> PathBuf {
        self.runtime
            .join(wire::directory_name().unwrap())
            .join(name)
    }
    async fn op(&self, request: Value) -> Value {
        let (header, body) = wire::call(&self.socket("control.sock"), &request)
            .await
            .unwrap();
        assert_eq!(header["status"], 200, "{request}");
        serde_json::from_slice(&body).unwrap()
    }
    /// A paired device's request: its status and body.
    async fn api(&self, method: &str, path: &str, body: Value) -> (u64, Value) {
        let request =
            json!({"method": method, "path": path, "body": body, "client": {"id": PHONE}});
        let (header, body) = wire::call(&self.socket("api.sock"), &request)
            .await
            .unwrap();
        (
            header["status"].as_u64().unwrap(),
            serde_json::from_slice(&body).unwrap(),
        )
    }
    async fn page(&self, page: &str) -> Description {
        let reply = self
            .op(json!({"type": "settings.page.get", "page": page, "form": "desktop"}))
            .await;
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["host"], "Test Host");
        serde_json::from_value(reply["page"].clone()).unwrap()
    }
    async fn shutdown(mut self) {
        assert_eq!(
            self.op(json!({"type": "shutdown"})).await,
            json!({"ok": true})
        );
        tokio::time::timeout(Duration::from_secs(30), self.task.take().unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

async fn started() -> Host {
    let f = fixture();
    let profile = f.base.join("profile");
    let runtime = f.base.join("run");
    for dir in [&profile, &runtime] {
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(
        profile.join("streaming.ini"),
        "[host]\nport=49188\nname=Test Host\n\n[quality]\nfps=60\n",
    )
    .unwrap();
    let options = Options {
        profile: profile.clone(),
        runtime: runtime.clone(),
        // Never started: the host stays off (autostart false).
        backend: f.base.join("no-backend"),
        autostart: false,
        library: f.inputs.clone(),
        extension_timeouts: timeouts(),
        extension_secrets: std::sync::Arc::new(
            host_daemon::extension_secrets::MemorySecrets::default(),
        ),
        installer: offline_installer(),
        source_keys: vec![],
        built_in_source: None,
        image_fetch: std::sync::Arc::new(
            mygs_host::host_daemon::extension_sources::CurlImages::default(),
        ),
        timing: Timing {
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
        },
        legacy_process_prefix: Some("mygs-no-such-process".into()),
        steam_helper: Some(f.base.join("steam-helper.py")),
        network: false,
    };
    let task = Some(tokio::spawn(host_daemon::run(options)));
    let host = Host {
        f,
        profile,
        runtime,
        task,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(host.socket("control.sock").exists() && host.socket("api.sock").exists()) {
        assert!(Instant::now() < deadline, "sockets never appeared");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    host
}

/// The item and the id and revision of its section.
fn item<'a>(page: &'a Description, id: &str) -> (&'a Item, String, String) {
    page.sections
        .iter()
        .find_map(|s| {
            s.items
                .iter()
                .find(|i| i.id == id)
                .map(|i| (i, s.id.clone(), s.revision.clone()))
        })
        .unwrap_or_else(|| panic!("{id} is not on the page"))
}

fn set(page: &str, d: &Description, id: &str, value: Value) -> Value {
    let (_, section, revision) = item(d, id);
    json!({"type": "settings.page.set", "page": page, "form": "desktop",
        "section": section, "revision": revision, "id": id, "value": value})
}

fn options(item: &Item) -> Vec<(String, String)> {
    let Kind::Choice { options, .. } = &item.kind else {
        panic!("{} is not a choice", item.id)
    };
    options
        .iter()
        .map(|o| (o.value.clone(), o.label.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_gets_every_page_with_values() {
    let host = started().await;
    let list = host
        .op(json!({"type": "settings.page.list", "form": "desktop"}))
        .await;
    assert_eq!(list["ok"], true, "{list}");
    assert_eq!(list["vocabulary"], mygs_page::VOCABULARY);
    let ids: Vec<&str> = list["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        mygs_library::settings_page::pages(mygs_library::settings_page::Form::Desktop)
    );
    assert_eq!(list["pages"][ids.len() - 1]["title"], "Hosting");
    for id in &ids {
        let page = host.page(id).await;
        assert!(!page.sections.is_empty(), "{id}");
    }
    let hosting = host.page("hosting").await;
    let (port, ..) = item(&hosting, "hosting.port");
    assert_eq!(port.value, json!(49188));
    assert_eq!(port.from, Some(mygs_page::ValueFrom::Machine));
    assert_eq!(port.locked, None);

    let arabic = host
        .op(json!({"type": "settings.page.list", "form": "desktop", "locale": "ar"}))
        .await;
    assert_eq!(arabic["pages"][ids.len() - 1]["title"], "الاستضافة");
    for refused in [
        json!({"type": "settings.page.get", "page": "nope", "form": "desktop"}),
        json!({"type": "settings.page.get", "page": "hosting", "form": "watch"}),
        json!({"type": "settings.page.get", "page": "../x", "form": "desktop"}),
    ] {
        let reply = host.op(refused.clone()).await;
        assert_eq!(reply["ok"], false, "{refused}");
    }
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn owner_write_of_a_host_setting_goes_through_settings_set() {
    let host = started().await;
    let page = host.page("downloads").await;
    let reply = host
        .op(set("downloads", &page, "downloads.parallel", json!(4)))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        (reply["store"].clone(), reply["value"].clone()),
        (json!("host"), json!(4))
    );
    let after: Description = serde_json::from_value(reply["page"].clone()).unwrap();
    assert_eq!(item(&after, "downloads.parallel").0.value, json!(4));
    let state = fs::read_to_string(host.f.base.join("downloads/state.json")).unwrap();
    assert!(state.contains("4"), "{state}");
    let values = host.op(json!({"type": "settings.resolve"})).await;
    assert_eq!(values["values"]["downloads.parallel"]["value"], 4);
    let changes = host
        .op(json!({"type": "settings.changes", "since": 0}))
        .await;
    assert_eq!(changes["changes"][0]["key"], "downloads.parallel");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_save_is_not_a_bad_value() {
    let host = started().await;
    let page = host.page("hosting").await;
    let bad = host
        .op(set("hosting", &page, "hosting.bind", json!("no such!")))
        .await;
    assert_eq!(bad, json!({"ok": false, "error": "value-invalid"}));
    // The host refuses to save through a linked profile folder, and still reads it.
    let real = host.f.base.join("profile-real");
    fs::rename(&host.profile, &real).unwrap();
    std::os::unix::fs::symlink(&real, &host.profile).unwrap();
    let reply = host
        .op(set("hosting", &page, "hosting.port", json!(49200)))
        .await;
    fs::remove_file(&host.profile).unwrap();
    fs::rename(&real, &host.profile).unwrap();
    assert_eq!(reply, json!({"ok": false, "error": "storage"}));
    let after = host.page("hosting").await;
    assert_eq!(item(&after, "hosting.port").0.value, json!(49188));
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn device_write_returns_the_checked_value_and_writes_nothing() {
    let host = started().await;
    let page = host.page("appearance").await;
    let reply = host
        .op(set("appearance", &page, "app.language", json!("ar")))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        (reply["store"].clone(), reply["value"].clone()),
        (json!("device"), json!("ar"))
    );
    let after: Description = serde_json::from_value(reply["page"].clone()).unwrap();
    assert_eq!(item(&after, "app.language").0.value, json!("ar"));
    let changes = host
        .op(json!({"type": "settings.changes", "since": 0}))
        .await;
    assert_eq!(changes["changes"], json!([]), "{changes}");
    // A choice the item does not offer.
    let reply = host
        .op(set("appearance", &page, "app.language", json!("pink")))
        .await;
    assert_eq!(reply, json!({"ok": false, "error": "value-invalid"}));
    host.shutdown().await;
}

/// An older device still sends its theme and may try to change it.
#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_is_gone_is_unknown_and_the_page_stays_whole() {
    let host = started().await;
    let page = host.page("appearance").await;
    let mut old = set("appearance", &page, "app.language", json!("en"));
    old["deviceValues"] = json!({"appearance.theme": "light", "app.language": "ar"});
    old["type"] = json!("settings.page.get");
    let reply = host.op(old.clone()).await;
    let served: Description = serde_json::from_value(reply["page"].clone()).unwrap();
    assert_eq!(item(&served, "app.language").0.value, json!("ar"));
    old["type"] = json!("settings.page.set");
    let (_, _, revision) = item(&served, "app.language");
    old["revision"] = json!(revision);
    for gone in ["appearance.theme", "appearance.nope"] {
        old["id"] = json!(gone);
        let reply = host.op(old.clone()).await;
        assert_eq!(reply, json!({"ok": false, "error": "item-unknown"}));
    }
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_viewer_gets_host_items_locked() {
    let host = started().await;
    let (status, list) = host
        .api("GET", "/mygs/v1/settings/pages", json!({"form": "phone"}))
        .await;
    assert_eq!(status, 200, "{list}");
    assert!(list["pages"].as_array().is_some_and(|p| !p.is_empty()));
    let (status, reply) = host
        .api(
            "GET",
            "/mygs/v1/settings/pages/hosting",
            json!({"form": "desktop", "facts": {}, "deviceValues": {}}),
        )
        .await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["host"], "Test Host");
    let page: Description = serde_json::from_value(reply["page"].clone()).unwrap();
    let (port, ..) = item(&page, "hosting.port");
    assert_eq!(port.locked.as_deref(), Some("Test Host"));
    assert_eq!(port.value, Value::Null);
    assert!(!reply.to_string().contains("49188"), "{reply}");
    // A device setting stays usable.
    let appearance: Description = serde_json::from_value(
        host.api(
            "GET",
            "/mygs/v1/settings/pages/appearance",
            json!({"form": "desktop"}),
        )
        .await
        .1["page"]
            .clone(),
    )
    .unwrap();
    assert_eq!(item(&appearance, "app.language").0.locked, None);
    for (method, path, body, code) in [
        (
            "POST",
            "/mygs/v1/settings/pages/hosting",
            json!({"form": "desktop"}),
            405,
        ),
        (
            "GET",
            "/mygs/v1/settings/pages/nope",
            json!({"form": "desktop"}),
            404,
        ),
        (
            "GET",
            "/mygs/v1/settings/pages/hosting",
            json!({"form": "fridge"}),
            400,
        ),
    ] {
        assert_eq!(
            host.api(method, path, body).await.0,
            code,
            "{method} {path}"
        );
    }
    host.shutdown().await;
}

async fn remote_put(host: &Host, page: &str, id: &str, value: Value) -> (u64, Value) {
    let (_, reply) = host
        .api(
            "GET",
            &format!("/mygs/v1/settings/pages/{page}"),
            json!({"form": "desktop"}),
        )
        .await;
    let d: Description = serde_json::from_value(reply["page"].clone()).unwrap();
    let (_, section, revision) = item(&d, id);
    host.api(
        "PUT",
        &format!("/mygs/v1/settings/pages/{page}"),
        json!({"form": "desktop", "section": section, "revision": revision, "id": id,
            "value": value}),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_write_of_a_host_item_is_refused() {
    let host = started().await;
    let ini = host.profile.join("streaming.ini");
    let before = fs::read(&ini).unwrap();
    let (status, reply) = remote_put(&host, "hosting", "hosting.port", json!(50000)).await;
    assert_eq!((status, reply), (403, json!({"error": "owner-only"})));
    assert_eq!(fs::read(&ini).unwrap(), before);
    // A device setting is checked and handed back; nothing is written on the host.
    let (status, reply) = remote_put(&host, "appearance", "app.language", json!("en")).await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(
        (reply["store"].clone(), reply["value"].clone()),
        (json!("device"), json!("en"))
    );
    let changes = host
        .op(json!({"type": "settings.changes", "since": 0}))
        .await;
    assert_eq!(changes["changes"], json!([]));
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_page_is_the_same_whatever_a_host_value_is() {
    let host = started().await;
    let read = || {
        host.api(
            "GET",
            "/mygs/v1/settings/pages/downloads",
            json!({"form": "desktop"}),
        )
    };
    let before = read().await;
    let owner = host.page("downloads").await;
    let changed = host
        .op(
            json!({"type": "settings.set", "key": "downloads.pause_while_gaming",
            "scope": "host", "value": false}),
        )
        .await;
    assert_eq!(changed["ok"], true, "{changed}");
    assert_ne!(host.page("downloads").await, owner, "the value did change");
    assert_eq!(read().await, before);
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_write_of_a_locked_choice_item_is_refused() {
    let host = started().await;
    let owner = host.page("compatibility").await;
    let (default_runtime, ..) = item(&owner, "compatibility.default_runtime");
    let (choice, _) = options(default_runtime).into_iter().next().unwrap();
    let compat = host.f.base.join("compatibility.json");
    let before = fs::read(&compat).ok();
    let (status, reply) = remote_put(
        &host,
        "compatibility",
        "compatibility.default_runtime",
        json!(choice),
    )
    .await;
    assert_eq!((status, reply), (403, json!({"error": "owner-only"})));
    assert_eq!(fs::read(&compat).ok(), before);
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_section_revision_is_refused() {
    let host = started().await;
    let page = host.page("downloads").await;
    let (_, parallel_section, _) = item(&page, "downloads.parallel");
    let (_, pause_section, _) = item(&page, "downloads.pause_while_gaming");
    assert_eq!(parallel_section, pause_section);
    // Another device or the owner changes a row of the same section meanwhile.
    let other = host
        .op(
            json!({"type": "settings.set", "key": "downloads.pause_while_gaming",
            "scope": "host", "value": false}),
        )
        .await;
    assert_eq!(other["ok"], true, "{other}");
    let reply = host
        .op(set("downloads", &page, "downloads.parallel", json!(4)))
        .await;
    assert_eq!(reply, json!({"ok": false, "error": "page-stale"}));
    let values = host.op(json!({"type": "settings.resolve"})).await;
    assert_ne!(values["values"]["downloads.parallel"]["value"], 4);
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn values_from_choices_are_listed() {
    let host = started().await;
    let page = host.page("compatibility").await;
    let listed = options(item(&page, "compatibility.default_runtime").0);
    for family in mygs_runners::families() {
        let choice = (
            format!("latest:{}", family.id),
            format!("Latest {}", family.name),
        );
        assert!(listed.contains(&choice), "{choice:?} in {listed:?}");
    }
    host.shutdown().await;
}
