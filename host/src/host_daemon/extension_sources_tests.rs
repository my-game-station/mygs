use super::*;
use mygs_extension::sources::certificate_text;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

const URL: &str = "https://src.example/index.json";
const WARNING: &str = "Not certified by MyGS. It could be risky.";

struct Key(Ed25519KeyPair);
impl Key {
    fn new() -> Key {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Key(Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap())
    }
    fn public(&self) -> String {
        crate::host_library::base64(self.0.public_key().as_ref())
    }
    fn sign(&self, data: &[u8]) -> String {
        crate::host_library::base64(self.0.sign(data).as_ref())
    }
}

#[derive(Default)]
struct Files(
    Mutex<HashMap<String, Vec<u8>>>,
    std::sync::atomic::AtomicU32,
);
impl Fetch for Files {
    fn bytes(&self, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        self.1.fetch_add(1, Ordering::SeqCst);
        let bytes = self.0.lock().unwrap().get(url).cloned();
        let bytes = bytes.ok_or_else(|| anyhow::anyhow!("unreachable"))?;
        anyhow::ensure!(bytes.len() as u64 <= limit, "too large");
        Ok(bytes)
    }
    fn file(&self, _: &str, _: &Path, _: u64) -> anyhow::Result<()> {
        anyhow::bail!("unused")
    }
}

#[derive(Default)]
struct Images {
    hosts: Mutex<HashMap<String, Vec<IpAddr>>>,
    replies: Mutex<HashMap<String, ImageReply>>,
    gets: Mutex<u32>,
}
impl ImageFetch for Images {
    fn resolve(&self, host: &str) -> anyhow::Result<Vec<IpAddr>> {
        Ok(self
            .hosts
            .lock()
            .unwrap()
            .get(host)
            .cloned()
            .unwrap_or_default())
    }
    fn get(&self, url: &str, _: IpAddr, _: u64) -> anyhow::Result<ImageReply> {
        *self.gets.lock().unwrap() += 1;
        let reply = self.replies.lock().unwrap().remove(url);
        reply.ok_or_else(|| anyhow::anyhow!("no reply"))
    }
}

struct Host {
    dir: tempfile::TempDir,
    files: Arc<Files>,
    images: Arc<Images>,
    sources: Sources,
}

fn host(keys: &[String]) -> Host {
    host_with(keys, None)
}

fn host_with(keys: &[String], built_in: Option<BuiltIn>) -> Host {
    let dir = tempfile::tempdir().unwrap();
    let files = Arc::new(Files::default());
    let images = Arc::new(Images::default());
    let sources = Sources::new(
        &dir.path().join("data"),
        files.clone(),
        images.clone(),
        keys.to_vec(),
        built_in,
    );
    Host {
        dir,
        files,
        images,
        sources,
    }
}

fn entry(id: &str, repository: &str, name: &str) -> Value {
    json!({"id": id, "type": "emulator", "repository": repository, "name": name,
        "publisher": "Pub", "updated": "2026-12-21",
        "icon": "https://img.example/icon.png", "logo": "https://img.example/logo.png"})
}

fn index(key: &Key, url: &str, serial: u64, entries: Vec<Value>, cert: Option<&Key>) -> Vec<u8> {
    let mut v = json!({"format": 1, "serial": serial, "url": url, "name": "Src",
        "publisher": "Pub", "key": key.public(), "entries": entries});
    if let Some(mygs) = cert {
        v["certificate"] =
            json!({"signature": mygs.sign(certificate_text("Src", &key.public()).as_bytes())});
    }
    serde_json::to_vec(&v).unwrap()
}

impl Host {
    fn serve(&self, url: &str, key: &Key, bytes: Vec<u8>) {
        let mut files = self.files.0.lock().unwrap();
        files.insert(format!("{url}.sig"), key.sign(&bytes).into_bytes());
        files.insert(url.to_string(), bytes);
    }
    fn op(&self, kind: &str, request: Value) -> Value {
        self.op_with(kind, request, &[])
    }
    fn op_with(&self, kind: &str, request: Value, installed: &[Installed]) -> Value {
        let Value::Object(request) = request else {
            panic!()
        };
        self.sources.op(kind, &request, installed)
    }
    fn add(&self, url: &str) -> String {
        let reply = self.op("extensions.sources.add", json!({"url": url}));
        assert_eq!(reply["ok"], true, "{reply}");
        reply["source"]["id"].as_str().unwrap().to_string()
    }
    fn items(&self) -> Vec<Value> {
        let reply = self.op("extensions.store.list", json!({}));
        reply["items"].as_array().unwrap().clone()
    }
    /// Moves a source's stored times back, instead of waiting.
    fn age(&self, id: &str, secs: u64) {
        let mut state = self.sources.load().unwrap();
        let record = state.sources.iter_mut().find(|s| s.id == id).unwrap();
        record.refreshed_unix = record.refreshed_unix.saturating_sub(secs);
        if let Some(failing) = &mut record.failing {
            failing.since_unix -= secs;
            failing.first_unix -= secs;
        }
        self.sources.save(&state).unwrap();
    }
    /// A new host over the same folder: a restart, or an update with other pinned values.
    fn reopen(&mut self, keys: &[String], built_in: Option<BuiltIn>) {
        self.sources = Sources::new(
            &self.dir.path().join("data"),
            self.files.clone(),
            self.images.clone(),
            keys.to_vec(),
            built_in,
        );
    }
    fn refreshing(&self) -> bool {
        let reply = self.op("extensions.store.list", json!({}));
        reply["refreshing"].as_bool().unwrap()
    }
    fn listed(&self, id: &str) -> Value {
        let reply = self.op("extensions.sources.list", json!({}));
        reply["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    }
}

#[test]
fn an_uncertified_source_needs_acceptance_before_it_lists() {
    let (h, k) = (host(&[]), Key::new());
    h.serve(
        URL,
        &k,
        index(
            &k,
            URL,
            1,
            vec![entry("one", "https://github.com/o/one", "One")],
            None,
        ),
    );
    let reply = h.op("extensions.sources.add", json!({"url": URL}));
    assert_eq!(reply["source"]["accepted"], false);
    assert_eq!(reply["warning"], WARNING);
    assert!(h.items().is_empty());
    let id = reply["source"]["id"].as_str().unwrap();
    assert_eq!(id.len(), 12);
    let accepted = h.op("extensions.sources.accept", json!({"source": id}));
    assert_eq!(accepted["ok"], true);
    let items = h.items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["repository"], "github.com/o/one");
    assert_eq!(items[0]["source"], id);
    assert_eq!(
        h.op("extensions.sources.add", json!({"url": URL}))["code"],
        "source-exists"
    );
    assert_eq!(
        h.op(
            "extensions.sources.add",
            json!({"url": "http://src.example/i.json"})
        )["code"],
        "source-url-invalid"
    );
}

#[test]
fn a_certified_source_lists_at_once() {
    let mygs = Key::new();
    let (h, k) = (host(&[mygs.public()]), Key::new());
    let one = entry("one", "https://github.com/o/one", "One");
    h.serve(URL, &k, index(&k, URL, 1, vec![one], Some(&mygs)));
    let reply = h.op("extensions.sources.add", json!({"url": URL}));
    assert_eq!(reply["source"]["certified"], true);
    assert_eq!(reply["source"]["accepted"], true);
    assert!(reply.get("warning").is_none());
    assert_eq!(h.items().len(), 1);
}

#[test]
fn a_changed_key_marks_the_source_broken_and_keeps_its_listing() {
    let (h, k, other) = (host(&[]), Key::new(), Key::new());
    let one = entry("one", "https://github.com/o/one", "One");
    h.serve(URL, &k, index(&k, URL, 1, vec![one.clone()], None));
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    assert_eq!(h.items().len(), 1);
    let first = index(&k, URL, 1, vec![one.clone()], None);
    h.serve(URL, &other, index(&other, URL, 2, vec![one.clone()], None));
    let reply = h.op("extensions.sources.refresh", json!({"source": id}));
    assert_eq!(reply["ok"], true, "{reply}");
    let listed = h.listed(&id);
    assert_eq!(listed["broken"], "key-changed");
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["fingerprint"], fingerprint(&k.public()));
    assert!(h.items().is_empty());
    // The old key again, as a no-op and as a newer index: still broken until removed.
    h.serve(URL, &k, first);
    h.op("extensions.sources.refresh", json!({"source": id}));
    assert_eq!(h.listed(&id)["broken"], "key-changed");
    h.serve(URL, &k, index(&k, URL, 3, vec![one], None));
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(&id)["broken"], "key-changed");
    h.op("extensions.sources.remove", json!({"source": id}));
    h.add(URL);
    assert_eq!(h.listed(&id)["broken"], Value::Null);
}

#[test]
fn an_older_index_is_refused_as_rollback() {
    let (h, k) = (host(&[]), Key::new());
    let first = index(
        &k,
        URL,
        5,
        vec![entry("one", "https://github.com/o/one", "One")],
        None,
    );
    h.serve(URL, &k, first.clone());
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    let older = vec![entry("one", "https://github.com/o/one", "Old")];
    h.serve(URL, &k, index(&k, URL, 4, older.clone(), None));
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(&id)["failing"], "source-rollback");
    assert_eq!(h.listed(&id)["broken"], Value::Null);
    assert_eq!(h.items()[0]["name"], "One");
    h.age(&id, 3600);
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(&id)["broken"], "source-rollback");
    let state = h.sources.load().unwrap();
    assert_eq!(state.sources[0].entries[0].name, "One");
    assert_eq!(state.sources[0].serial, 5);
    // The same serial with other bytes is refused too.
    h.serve(URL, &k, index(&k, URL, 5, older, None));
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(&id)["broken"], "source-rollback");
    // The same index again is a plain refresh.
    h.serve(URL, &k, first);
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(&id)["broken"], Value::Null);
    assert_eq!(h.items()[0]["name"], "One");
}

#[test]
fn store_list_carries_game_and_origin() {
    let (h, k) = (host(&[]), Key::new());
    let mut recomp = entry("recomp", "https://github.com/o/recomp", "Recomp");
    recomp["type"] = json!("recomp");
    recomp["game"] = json!("The Legend of Zelda: Majora's Mask");
    recomp["origin"] = json!("Nintendo 64");
    recomp["cover"] = json!("https://img.example/cover.png");
    recomp["stars"] = json!(12);
    recomp["features"] = json!(["60 FPS"]);
    let old = entry("old", "https://github.com/o/old", "Old");
    h.serve(URL, &k, index(&k, URL, 1, vec![recomp, old], None));
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    let items = h.items();
    assert_eq!(items.len(), 2);
    let item = |repository: &str| {
        items
            .iter()
            .find(|i| i["repository"] == repository)
            .cloned()
            .unwrap()
    };
    let r = item("github.com/o/recomp");
    assert_eq!(r["type"], "recomp");
    assert_eq!(r["game"], "The Legend of Zelda: Majora's Mask");
    assert_eq!(r["origin"], "Nintendo 64");
    // The Store asks only for pictures that exist.
    assert_eq!((&r["cover"], &r["hero"]), (&json!(true), &json!(false)));
    assert_eq!(
        (&r["stars"], &r["features"][0]),
        (&json!(12), &json!("60 FPS"))
    );
    assert_eq!(r["genre"], Value::Null);
    let o = item("github.com/o/old");
    assert_eq!(o["game"], Value::Null);
    assert_eq!(o["origin"], Value::Null);
}

#[test]
fn removing_a_source_lists_its_installed_extensions_first() {
    let (h, k) = (host(&[]), Key::new());
    h.serve(
        URL,
        &k,
        index(
            &k,
            URL,
            1,
            vec![entry("x", "https://github.com/o/x", "X")],
            None,
        ),
    );
    let id = h.add(URL);
    let root = h.dir.path().join("extensions");
    std::fs::create_dir_all(root.join("x")).unwrap();
    std::fs::write(root.join("x/marker"), b"kept").unwrap();
    let mut state = h.sources.load().unwrap();
    state.installed_from.insert("x".into(), id.clone());
    h.sources.save(&state).unwrap();
    let installed = [Installed {
        id: "x".into(),
        name: "X".into(),
        url: Some("https://github.com/o/x".into()),
    }];

    let refused = h.op_with(
        "extensions.sources.remove",
        json!({"source": id}),
        &installed,
    );
    assert_eq!(refused["ok"], false);
    assert_eq!(refused["code"], "source-has-installed");
    assert_eq!(refused["installed"], json!([{"id": "x", "name": "X"}]));
    assert_eq!(h.listed(&id)["id"], id);

    let removed = h.op_with(
        "extensions.sources.remove",
        json!({"source": id, "confirm": true}),
        &installed,
    );
    assert_eq!(removed["ok"], true, "{removed}");
    assert_eq!(h.listed(&id), Value::Null);
    assert_eq!(h.sources.load().unwrap().installed_from["x"], id);
    assert_eq!(std::fs::read(root.join("x/marker")).unwrap(), b"kept");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
}

#[test]
fn a_broken_source_changes_nothing_installed() {
    let (h, k) = (host(&[]), Key::new());
    let x = entry("x", "https://github.com/o/x", "X");
    h.serve(URL, &k, index(&k, URL, 1, vec![x.clone()], None));
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    let mut state = h.sources.load().unwrap();
    state.installed_from.insert("x".into(), id.clone());
    h.sources.save(&state).unwrap();
    h.serve(URL, &k, b"not an index".to_vec());
    h.op("extensions.sources.refresh", json!({"source": id}));
    let listed = h.listed(&id);
    assert_eq!(listed["broken"], "source-index-invalid");
    assert_eq!(listed["count"], 1);
    assert_eq!(h.sources.load().unwrap().installed_from["x"], id);
    // A later good refresh clears it.
    h.serve(URL, &k, index(&k, URL, 2, vec![x], None));
    h.op("extensions.sources.refresh", json!({"source": id}));
    assert_eq!(h.listed(&id)["broken"], Value::Null);
}

#[test]
fn the_state_file_is_private_and_versioned() {
    let (h, k) = (host(&[]), Key::new());
    h.serve(URL, &k, index(&k, URL, 1, vec![], None));
    h.add(URL);
    let file = h.dir.path().join("data/extension-sources.json");
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"version\":1"), "{text}");

    let elsewhere = h.dir.path().join("elsewhere.json");
    std::fs::rename(&file, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    let reply = h.op("extensions.sources.list", json!({}));
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["code"], "source-state-invalid");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), text);
}

fn image_host(ip: &str) -> (Host, String) {
    let (h, k) = (host(&[]), Key::new());
    h.serve(
        URL,
        &k,
        index(
            &k,
            URL,
            1,
            vec![entry("x", "https://github.com/o/x", "X")],
            None,
        ),
    );
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    h.images
        .hosts
        .lock()
        .unwrap()
        .insert("img.example".into(), vec![ip.parse().unwrap()]);
    (h, id)
}

fn png(size: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.resize(size, 0);
    bytes
}

#[test]
fn an_image_on_a_private_address_is_never_fetched() {
    let (h, _) = image_host("192.168.7.5");
    h.images.replies.lock().unwrap().insert(
        "https://img.example/icon.png".into(),
        ImageReply {
            status: 200,
            location: None,
            bytes: png(100),
        },
    );
    let reply = h.op(
        "extensions.store.image",
        json!({"repository": "github.com/o/x", "which": "icon"}),
    );
    assert_eq!(reply["code"], "image-unavailable");
    assert_eq!(*h.images.gets.lock().unwrap(), 0);
}

#[test]
fn a_redirect_to_a_local_address_is_not_followed() {
    let (h, _) = image_host("93.184.216.34");
    h.images
        .hosts
        .lock()
        .unwrap()
        .insert("localhost".into(), vec!["127.0.0.1".parse().unwrap()]);
    let mut replies = h.images.replies.lock().unwrap();
    replies.insert(
        "https://img.example/icon.png".into(),
        ImageReply {
            status: 302,
            location: Some("https://localhost/x.png".into()),
            bytes: vec![],
        },
    );
    replies.insert(
        "https://localhost/x.png".into(),
        ImageReply {
            status: 200,
            location: None,
            bytes: png(100),
        },
    );
    drop(replies);
    let reply = h.op(
        "extensions.store.image",
        json!({"repository": "github.com/o/x", "which": "icon"}),
    );
    assert_eq!(reply["code"], "image-unavailable");
    assert_eq!(*h.images.gets.lock().unwrap(), 1);
}

#[test]
fn images_are_cached_and_limited() {
    let (h, _) = image_host("93.184.216.34");
    let mut replies = h.images.replies.lock().unwrap();
    replies.insert(
        "https://img.example/icon.png".into(),
        ImageReply {
            status: 200,
            location: None,
            bytes: png(100),
        },
    );
    replies.insert(
        "https://img.example/logo.png".into(),
        ImageReply {
            status: 200,
            location: None,
            bytes: png(3 * 1024 * 1024),
        },
    );
    drop(replies);
    let icon = json!({"repository": "github.com/o/x", "which": "icon"});
    let first = h.op("extensions.store.image", icon.clone());
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(first["type"], "image/png");
    assert_eq!(first["base64"], crate::host_library::base64(&png(100)));
    let second = h.op("extensions.store.image", icon);
    assert_eq!(second, first);
    assert_eq!(*h.images.gets.lock().unwrap(), 1);
    let logo = h.op(
        "extensions.store.image",
        json!({"repository": "github.com/o/x", "which": "logo"}),
    );
    assert_eq!(logo["code"], "image-unavailable");
}

#[test]
fn a_picture_that_changed_at_its_address_is_fetched_again_after_a_day() {
    let (h, _) = image_host("93.184.216.34");
    let url = "https://img.example/icon.png";
    let serve = |status, bytes| {
        let reply = ImageReply {
            status,
            location: None,
            bytes,
        };
        h.images.replies.lock().unwrap().insert(url.into(), reply);
    };
    // What a view shows, then its background work.
    let shown = || {
        let request = json!({"repository": "github.com/o/x", "which": "icon"});
        let reply = h.op("extensions.store.image", request);
        h.sources.refresh_images();
        reply["base64"].as_str().unwrap_or_default().to_owned()
    };
    let gets = || *h.images.gets.lock().unwrap();
    let saved = h.sources.images.join(sha256(url.as_bytes()));
    let age = |secs| {
        let file = std::fs::File::open(&saved).unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        file.set_modified(time - std::time::Duration::from_secs(secs))
            .unwrap();
    };
    let picture = |size| crate::host_library::base64(&png(size));

    serve(200, png(100));
    assert_eq!(shown(), picture(100));
    serve(200, png(200));
    assert_eq!(shown(), picture(100));
    assert_eq!(gets(), 1, "a picture of today is not asked for again");

    age(PICTURE_SECS);
    assert_eq!(shown(), picture(100), "the saved one shows at once");
    assert_eq!(shown(), picture(200));
    assert_eq!(gets(), 2);

    // No answer, an error and a page that is no picture all keep the saved one.
    age(PICTURE_SECS);
    assert_eq!(shown(), picture(200));
    assert_eq!(shown(), picture(200));
    assert_eq!(gets(), 3, "a failure is not repeated at once");
    for (status, bytes) in [(404, vec![]), (200, b"<html>".to_vec())] {
        serve(status, bytes);
        age(RETRY_SECS);
        assert_eq!(shown(), picture(200));
        assert_eq!(shown(), picture(200));
    }
    assert_eq!(gets(), 5);
    serve(200, png(300));
    age(RETRY_SECS);
    shown();
    assert_eq!(shown(), picture(300));
}

#[test]
fn the_choice_changes_only_the_details() {
    let (h, a, b) = (host(&[]), Key::new(), Key::new());
    let other = "https://other.example/index.json";
    h.serve(
        URL,
        &a,
        index(
            &a,
            URL,
            1,
            vec![entry("e", "https://github.com/Own/Repo", "First")],
            None,
        ),
    );
    h.serve(
        other,
        &b,
        index(
            &b,
            other,
            1,
            vec![entry("e", "https://github.com/own/repo", "Second")],
            None,
        ),
    );
    let (one, two) = (h.add(URL), h.add(other));
    h.op("extensions.sources.accept", json!({"source": one}));
    h.op("extensions.sources.accept", json!({"source": two}));
    let installed = [Installed {
        id: "e".into(),
        name: "E".into(),
        url: Some("https://github.com/OWN/repo.git/".into()),
    }];
    let list = |h: &Host| {
        h.op_with("extensions.store.list", json!({}), &installed)["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let items = list(&h);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["repository"], "github.com/own/repo");
    assert_eq!(items[0]["installed"], true);
    assert_eq!(items[0]["sources"].as_array().unwrap().len(), 2);
    let first = items[0]["source"].as_str().unwrap().to_string();
    let next = if first == one { &two } else { &one };
    let chose = h.op(
        "extensions.store.choose",
        json!({"repository": "github.com/own/repo", "source": next}),
    );
    assert_eq!(chose["ok"], true, "{chose}");
    let after = list(&h);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["repository"], "github.com/own/repo");
    assert_eq!(after[0]["source"], *next);
    assert_ne!(after[0]["name"], items[0]["name"]);
    assert_eq!(after[0]["sources"], items[0]["sources"]);
    assert_eq!(
        h.op(
            "extensions.store.choose",
            json!({"repository": "github.com/own/repo", "source": "000000000000"})
        )["code"],
        "source-unknown"
    );
}

#[test]
fn installed_matching_normalises_the_recorded_url() {
    let want = "github.com/own/repo";
    for url in [
        "https://github.com/Own/Repo",
        "https://github.com/own/repo/",
        "https://github.com/own/repo.git",
        "https://GitHub.com/own/Repo.git/",
    ] {
        assert_eq!(normal_repository(url), want, "{url}");
    }
    assert_ne!(
        normal_repository("https://github.com/own/repo/tree/v1"),
        want
    );
    assert_eq!(
        normal_repository("https://GitLab.com/G/Sub/Repo.git/"),
        "gitlab.com/g/sub/repo"
    );
}

#[test]
fn a_store_install_lists_items_on_another_host() {
    let (h, k) = (host(&[]), Key::new());
    h.serve(
        URL,
        &k,
        index(
            &k,
            URL,
            1,
            vec![
                entry("lab", "https://gitlab.com/g/sub/lab", "Lab"),
                entry("hub", "https://github.com/o/hub", "Hub"),
            ],
            None,
        ),
    );
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    let target = |repository: &str| {
        let Value::Object(request) = json!({"repository": repository}) else {
            panic!()
        };
        h.sources.inspect_target(&request)
    };
    assert_eq!(target("gitlab.com/g/sub/lab").unwrap().entry.id, "lab");
    assert_eq!(target("github.com/o/hub").unwrap().entry.id, "hub");
}

#[test]
fn the_same_repository_on_two_hosts_is_two_items() {
    let (h, k) = (host(&[]), Key::new());
    h.serve(
        URL,
        &k,
        index(
            &k,
            URL,
            1,
            vec![
                entry("a", "https://github.com/o/r", "A"),
                entry("b", "https://codeberg.org/o/r", "A"),
            ],
            None,
        ),
    );
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    let installed = [Installed {
        id: "a".into(),
        name: "A".into(),
        url: Some("https://github.com/o/r".into()),
    }];
    let items = h.op_with("extensions.store.list", json!({}), &installed)["items"]
        .as_array()
        .unwrap()
        .clone();
    let state: Vec<_> = items
        .iter()
        .map(|i| {
            (
                i["repository"].as_str().unwrap(),
                i["installed"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        state,
        [("codeberg.org/o/r", false), ("github.com/o/r", true)]
    );
}

#[test]
fn choosing_an_unaccepted_or_broken_source_is_refused() {
    let (h, a, b) = (host(&[]), Key::new(), Key::new());
    let other = "https://other.example/index.json";
    let e = entry("e", "https://github.com/o/e", "E");
    h.serve(URL, &a, index(&a, URL, 1, vec![e.clone()], None));
    h.serve(other, &b, index(&b, other, 1, vec![e], None));
    let (one, two) = (h.add(URL), h.add(other));
    h.op("extensions.sources.accept", json!({"source": one}));
    let choose = |source: &str| {
        h.op(
            "extensions.store.choose",
            json!({"repository": "github.com/o/e", "source": source}),
        )["code"]
            .clone()
    };
    assert_eq!(choose(&two), "store-source-unavailable");
    h.op("extensions.sources.accept", json!({"source": two}));
    h.serve(other, &b, b"not an index".to_vec());
    h.op("extensions.sources.refresh", json!({"source": two}));
    assert_eq!(choose(&two), "store-source-unavailable");
    assert_eq!(choose(&one), Value::Null);
}

#[test]
fn odd_image_hosts_are_refused() {
    let long_label = format!("{}.example", "a".repeat(64));
    let long_name = format!("{}.example", vec!["a".repeat(60); 5].join("."));
    for url in [
        "https://127.1/x.png",
        "https://0x7f.0.0.1/x.png",
        "https://2130706433/x.png",
        "https://010.0.0.1/x.png",
        "https://1.2.3.4.5/x.png",
        "https://img.example./x.png",
        "https://img..example/x.png",
        "https://-img.example/x.png",
        "https://img-.example/x.png",
        "https://img.example:8443/x.png",
        "https://user@img.example/x.png",
        "https://[::1]/x.png",
        &format!("https://{long_label}/x.png"),
        &format!("https://{long_name}/x.png"),
    ] {
        assert!(https_host(url).is_none(), "{url}");
    }
    assert_eq!(
        https_host("https://IMG.Example/x.png?a=1"),
        Some(("img.example".to_string(), "/x.png?a=1"))
    );
    assert_eq!(
        https_host("https://93.184.216.34").unwrap().0,
        "93.184.216.34"
    );

    // Through the op: never resolved to a fetch.
    let (h, k) = (host(&[]), Key::new());
    let mut e = entry("x", "https://github.com/o/x", "X");
    e["icon"] = json!("https://127.1/x.png");
    h.serve(URL, &k, index(&k, URL, 1, vec![e], None));
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    h.images
        .hosts
        .lock()
        .unwrap()
        .insert("127.1".into(), vec!["93.184.216.34".parse().unwrap()]);
    let reply = h.op(
        "extensions.store.image",
        json!({"repository": "github.com/o/x", "which": "icon"}),
    );
    assert_eq!(reply["code"], "image-unavailable");
    assert_eq!(*h.images.gets.lock().unwrap(), 0);
}

fn store(source: &str, repository: &str) -> Value {
    json!({"source": source, "repository": repository})
}

#[test]
fn the_store_install_check_refuses_in_order() {
    let (h, a, b) = (host(&[]), Key::new(), Key::new());
    let other = "https://other.example/index.json";
    let entries = vec![
        entry("hub", "https://github.com/o/hub", "Hub"),
        entry("lab", "https://gitlab.com/g/lab", "Lab"),
    ];
    h.serve(URL, &a, index(&a, URL, 1, entries.clone(), None));
    h.serve(other, &b, index(&b, other, 1, entries, None));
    let (one, two) = (h.add(URL), h.add(other));
    h.op("extensions.sources.accept", json!({"source": one}));
    let hub = "https://github.com/o/hub";
    let check = |store: Value, url: &str, id: &str| h.sources.check_install(&store, url, id);

    assert_eq!(
        check(
            store(&one, "gitlab.com/g/lab"),
            "https://gitlab.com/g/lab",
            "lab"
        ),
        Ok(one.clone())
    );
    assert_eq!(
        check(store("nope", "github.com/o/hub"), hub, "hub"),
        Err("store-source-unavailable")
    );
    assert_eq!(
        check(store(&two, "github.com/o/hub"), hub, "hub"),
        Err("store-source-unavailable"),
        "not accepted"
    );
    assert_eq!(
        check(
            store(&one, "github.com/o/none"),
            "https://github.com/o/none",
            "hub"
        ),
        Err("store-source-unavailable"),
        "not listed by the source"
    );
    assert_eq!(
        check(
            store(&one, "github.com/o/hub"),
            "https://github.com/o/other",
            "hub"
        ),
        Err("store-source-unavailable"),
        "another repository"
    );
    assert_eq!(
        check(store(&one, "github.com/o/hub"), hub, "other"),
        Err("store-id-mismatch")
    );
    assert_eq!(
        check(json!("github.com/o/hub"), hub, "hub"),
        Err("store-source-unavailable")
    );
    assert_eq!(
        check(
            store(&one, "GitHub.com/O/Hub"),
            "https://github.com/O/hub.git",
            "hub"
        ),
        Ok(one.clone())
    );
    // A broken source is unavailable too.
    h.serve(URL, &a, b"not an index".to_vec());
    h.op("extensions.sources.refresh", json!({"source": one}));
    assert_eq!(
        check(store(&one, "github.com/o/hub"), hub, "hub"),
        Err("store-source-unavailable")
    );
    assert!(h.sources.load().unwrap().installed_from.is_empty());
}

#[test]
fn list_shows_a_gone_source() {
    let (h, k) = (host(&[]), Key::new());
    h.serve(
        URL,
        &k,
        index(
            &k,
            URL,
            1,
            vec![entry("x", "https://github.com/o/x", "X")],
            None,
        ),
    );
    let id = h.add(URL);
    h.sources.record_install("x", Some(&id));
    h.sources.record_install("y", Some("gone1"));
    let mut list = json!({"extensions": [{"id": "x"}, {"id": "y"}, {"id": "z"}]});
    h.sources.add_store_sources(&mut list);
    assert_eq!(
        list["extensions"],
        json!([
            {"id": "x", "store_source": {"id": id, "name": "Src"}},
            {"id": "y", "store_source": {"id": "gone1", "gone": true}},
            {"id": "z"},
        ])
    );
    // A pasted install forgets the source.
    h.sources.record_install("x", None);
    assert!(!h.sources.load().unwrap().installed_from.contains_key("x"));
}

/// The production fetch pins the checked address and cuts an oversized body: `img.invalid`
/// does not resolve, so a 200 from the local TLS server proves the pin.
#[test]
fn real_curl_fetch_is_pinned_and_capped() {
    use std::net::{IpAddr, TcpListener, TcpStream};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    if !Command::new("openssl")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        println!("real_curl_fetch_is_pinned_and_capped skipped: openssl is not on PATH");
        return;
    }
    let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap();
    let path = dir.path();
    let openssl = |args: &[&str]| {
        let out = Command::new("openssl")
            .args(args)
            .current_dir(path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "openssl {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "2",
        "-subj",
        "/CN=test ca",
    ]);
    openssl(&[
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
        "-subj",
        "/CN=img.invalid",
    ]);
    std::fs::write(path.join("ext.cnf"), "subjectAltName=DNS:img.invalid\n").unwrap();
    openssl(&[
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "server.pem",
        "-days",
        "2",
        "-extfile",
        "ext.cnf",
    ]);
    let small = b"\x89PNG\r\n\x1a\nsmall".to_vec();
    std::fs::write(path.join("small.png"), &small).unwrap();
    let mut big = b"\x89PNG\r\n\x1a\n".to_vec();
    big.resize(8 + 600 * 1024, 0);
    std::fs::write(path.join("big.png"), &big).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    struct Server(std::process::Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _server = Server(
        Command::new("openssl")
            .args([
                "s_server",
                "-accept",
                &format!("127.0.0.1:{port}"),
                "-cert",
                "server.pem",
                "-key",
                "server.key",
                "-WWW",
            ])
            .current_dir(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "openssl s_server did not listen");
        std::thread::sleep(Duration::from_millis(50));
    }
    let images = CurlImages {
        port,
        ca_file: Some(path.join("ca.pem")),
    };
    let address: IpAddr = "127.0.0.1".parse().unwrap();
    let reply = images
        .get("https://img.invalid/small.png", address, 524288)
        .unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(reply.bytes, small);
    let started = Instant::now();
    let refused = images.get("https://img.invalid/big.png", address, 524288);
    assert!(refused.is_err(), "the oversized body was not refused");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the oversized fetch took {:?}",
        started.elapsed()
    );
}

fn pinned(url: &str, key: &Key) -> Option<BuiltIn> {
    Some(BuiltIn {
        url: url.into(),
        key: key.public(),
    })
}

fn one() -> Vec<Value> {
    vec![entry("one", "https://github.com/o/one", "One")]
}

/// A host with the built-in source, its index served at serial 5 and refreshed once.
fn shipped() -> (Host, Key) {
    let k = Key::new();
    let h = host_with(&[], pinned(URL, &k));
    h.serve(URL, &k, index(&k, URL, 5, one(), None));
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.items().len(), 1);
    (h, k)
}

fn enable(h: &Host, enabled: bool) {
    let reply = h.op(
        "extensions.sources.enable",
        json!({"source": BUILT_IN_ID, "enabled": enabled}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
}

#[test]
fn the_built_in_source_is_there_on_first_run_and_beside_added_ones() {
    let k = Key::new();
    let mut h = host_with(&[], pinned(URL, &k));
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["url"], URL);
    assert_eq!(listed["name"], "MyGS Add-ons");
    assert_eq!(listed["publisher"], "MyGS");
    assert_eq!(listed["fingerprint"], fingerprint(&k.public()));
    for field in ["built_in", "enabled", "certified", "accepted"] {
        assert_eq!(listed[field], true, "{field}");
    }
    assert!(!h.dir.path().join("data/extension-sources.json").exists());

    // A file without the built-in source.
    let old = json!({"version": 1, "sources": [{"id": "0123456789ab", "url": "https://old.example/i.json",
        "key": k.public(), "certified": false, "accepted": true, "name": "Old", "publisher": "P",
        "entries": [], "refreshed_unix": 7, "serial": 1,
        "index_sha256": "x"}], "choices": {}, "installed_from": {}});
    std::fs::create_dir_all(h.dir.path().join("data")).unwrap();
    std::fs::write(
        h.dir.path().join("data/extension-sources.json"),
        old.to_string(),
    )
    .unwrap();
    h.reopen(&[], pinned(URL, &k));
    let all = h.op("extensions.sources.list", json!({}));
    assert_eq!(all["sources"][0]["id"], BUILT_IN_ID, "{all}");
    let listed = h.listed("0123456789ab");
    assert_eq!(listed["built_in"], false);
    // A build without the pinned key has no built-in source, stored or not.
    let state = h.sources.load().unwrap();
    h.sources.save(&state).unwrap();
    h.reopen(&[], None);
    assert_eq!(h.listed(BUILT_IN_ID), Value::Null);
}

#[test]
fn off_stays_off() {
    let (mut h, k) = shipped();
    enable(&h, false);
    assert!(h.items().is_empty());
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["enabled"], false);
    assert_eq!(listed["accepted"], true, "no uncertified warning for it");
    h.op("extensions.sources.accept", json!({"source": BUILT_IN_ID}));
    assert_eq!(h.listed(BUILT_IN_ID)["enabled"], false);
    h.reopen(&[], pinned(URL, &k));
    assert_eq!(h.listed(BUILT_IN_ID)["enabled"], false);
    let mygs = Key::new();
    h.reopen(&[mygs.public()], pinned(URL, &k));
    h.serve(URL, &k, index(&k, URL, 6, one(), Some(&mygs)));
    h.op("extensions.sources.refresh", json!({"source": BUILT_IN_ID}));
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.sources.load().unwrap().sources[0].serial, 6);
    assert_eq!(h.listed(BUILT_IN_ID)["enabled"], false);
    assert_eq!(h.listed(BUILT_IN_ID)["certified"], true);
    h.reopen(&[], pinned("https://moved.example/index.json", &Key::new()));
    assert_eq!(h.listed(BUILT_IN_ID)["enabled"], false);
    assert!(!h.refreshing(), "an off source is never due");
    enable(&h, true);
    assert!(h.refreshing());
}

#[test]
fn enable_is_for_the_built_in_source_only() {
    let (h, k) = (host_with(&[], pinned(URL, &Key::new())), Key::new());
    let other = "https://other.example/index.json";
    h.serve(other, &k, index(&k, other, 1, vec![], None));
    let id = h.add(other);
    let code = |request: Value| h.op("extensions.sources.enable", request)["code"].clone();
    assert_eq!(
        code(json!({"source": id, "enabled": false})),
        "source-not-built-in"
    );
    assert_eq!(
        code(json!({"source": "nope", "enabled": false})),
        "source-unknown"
    );
    for request in [
        json!({"source": BUILT_IN_ID}),
        json!({"source": BUILT_IN_ID, "enabled": "false"}),
    ] {
        let reply = h.op("extensions.sources.enable", request);
        assert_eq!(reply["ok"], false, "{reply}");
    }
    assert_eq!(h.listed(BUILT_IN_ID)["enabled"], true);
}

#[test]
fn a_changed_pinned_key_drops_what_the_old_key_signed() {
    let (mut h, _) = shipped();
    let new = Key::new();
    h.reopen(&[], pinned(URL, &new));
    let state = h.sources.load().unwrap();
    let record = &state.sources[0];
    assert_eq!(record.key, new.public());
    assert!(record.entries.is_empty() && record.index_sha256.is_empty());
    assert_eq!((record.serial, record.refreshed_unix), (0, 0));
    assert!(record.broken.is_none() && record.failing.is_none());
    assert!(h.items().is_empty());
    // Serial 0 from the new key is not a rollback of an empty record.
    h.serve(URL, &new, index(&new, URL, 0, one(), None));
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(BUILT_IN_ID)["failing"], Value::Null);
    assert_eq!(h.items().len(), 1);
}

#[test]
fn a_changed_pinned_address_keeps_entries_and_serial() {
    let (mut h, k) = shipped();
    h.files.0.lock().unwrap().clear();
    h.op("extensions.sources.refresh", json!({}));
    let before = h.sources.load().unwrap().sources[0].clone();
    let moved = "https://moved.example/index.json";
    h.reopen(&[], pinned(moved, &k));
    let after = h.sources.load().unwrap().sources[0].clone();
    assert_eq!(after.url, moved);
    assert_eq!(after.entries, before.entries);
    assert_eq!(
        (after.serial, &after.index_sha256),
        (5, &before.index_sha256)
    );
    assert_eq!(after.refreshed_unix, 0);
    assert!(after.broken.is_none() && after.failing.is_none());
}

#[test]
fn a_hand_added_copy_of_the_built_in_address_is_merged_into_it() {
    let k = Key::new();
    let mut h = host(&[]);
    h.serve(URL, &k, index(&k, URL, 1, one(), None));
    let id = h.add(URL);
    let mut state = h.sources.load().unwrap();
    state.choices.insert("github.com/o/one".into(), id.clone());
    state.installed_from.insert("one".into(), id.clone());
    h.sources.save(&state).unwrap();
    h.reopen(&[], pinned(URL, &k));
    let state = h.sources.load().unwrap();
    assert_eq!(state.sources.len(), 1);
    assert_eq!(state.sources[0].id, BUILT_IN_ID);
    assert_eq!(state.choices["github.com/o/one"], BUILT_IN_ID);
    assert_eq!(state.installed_from["one"], BUILT_IN_ID);
}

#[test]
fn the_built_in_source_cannot_be_added_or_removed() {
    let (h, _) = shipped();
    let added = h.op("extensions.sources.add", json!({"url": URL}));
    assert_eq!(added["code"], "source-exists");
    for confirm in [false, true] {
        let reply = h.op(
            "extensions.sources.remove",
            json!({"source": BUILT_IN_ID, "confirm": confirm}),
        );
        assert_eq!(reply["code"], "source-built-in");
    }
    assert_eq!(h.listed(BUILT_IN_ID)["id"], BUILT_IN_ID);
}

#[test]
fn a_key_change_is_checked_again_only_for_the_built_in_source() {
    let (h, k) = shipped();
    let (added, other) = (Key::new(), Key::new());
    let url = "https://other.example/index.json";
    h.serve(url, &added, index(&added, url, 1, one(), None));
    let id = h.add(url);
    h.serve(URL, &other, index(&other, URL, 6, one(), None));
    h.serve(url, &other, index(&other, url, 2, one(), None));
    for source in [BUILT_IN_ID, id.as_str()] {
        h.op("extensions.sources.refresh", json!({"source": source}));
        assert_eq!(h.listed(source)["broken"], "key-changed");
    }
    h.serve(URL, &k, index(&k, URL, 6, one(), None));
    h.serve(url, &added, index(&added, url, 2, one(), None));
    h.age(BUILT_IN_ID, 600);
    h.age(&id, 600);
    h.sources.refresh_stale();
    assert_eq!(h.listed(BUILT_IN_ID)["broken"], Value::Null);
    assert_eq!(h.listed(&id)["broken"], "key-changed");
}

#[test]
fn offline_at_first_run_is_quiet_and_retried_after_ten_minutes() {
    let k = Key::new();
    let h = host_with(&[], pinned(URL, &k));
    assert!(h.refreshing());
    h.sources.refresh_stale();
    assert!(!h.refreshing(), "checked, though it failed");
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["broken"], Value::Null);
    assert_eq!(listed["failing"], "source-unreachable");
    h.serve(URL, &k, index(&k, URL, 1, one(), None));
    h.sources.refresh_stale();
    assert!(h.items().is_empty(), "not again at once");
    h.age(BUILT_IN_ID, 600);
    assert!(h.refreshing());
    h.sources.refresh_stale();
    assert_eq!(h.items().len(), 1);
    assert_eq!(h.listed(BUILT_IN_ID)["failing"], Value::Null);
}

#[test]
fn a_week_unreachable_takes_the_entries_out_of_the_store() {
    let (mut h, k) = shipped();
    h.files.0.lock().unwrap().clear();
    h.op("extensions.sources.refresh", json!({}));
    h.age(BUILT_IN_ID, 6 * 24 * 3600);
    h.op("extensions.sources.refresh", json!({}));
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["broken"], Value::Null);
    assert_eq!(listed["failing"], "source-unreachable");
    assert_eq!(h.items().len(), 1);
    h.age(BUILT_IN_ID, 24 * 3600);
    h.op("extensions.sources.refresh", json!({}));
    assert!(h.items().is_empty());
    // A restart does not mistake it for an older host's record.
    h.reopen(&[], pinned(URL, &k));
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["broken"], "source-unreachable");
    assert_eq!(listed["failing"], "source-unreachable");
    assert!(h.items().is_empty());
    h.serve(URL, &k, index(&k, URL, 5, one(), None));
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(BUILT_IN_ID)["broken"], Value::Null);
    assert_eq!(h.items().len(), 1);
}

#[test]
fn a_new_index_with_the_old_signature_is_broken_only_if_it_stays() {
    let (h, k) = shipped();
    let newer = index(
        &k,
        URL,
        6,
        vec![entry("one", "https://github.com/o/one", "Two")],
        None,
    );
    h.files.0.lock().unwrap().insert(URL.into(), newer.clone());
    h.op("extensions.sources.refresh", json!({}));
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["broken"], Value::Null);
    assert_eq!(listed["failing"], "source-signature-invalid");
    assert_eq!(h.items()[0]["name"], "One");
    h.serve(URL, &k, newer.clone());
    h.age(BUILT_IN_ID, 600);
    h.sources.refresh_stale();
    assert_eq!(h.listed(BUILT_IN_ID)["failing"], Value::Null);
    assert_eq!(h.items()[0]["name"], "Two");

    // The same mismatch an hour later is broken, and the refused bytes are still not applied.
    let bad = index(&k, URL, 7, vec![], None);
    h.files.0.lock().unwrap().insert(URL.into(), bad);
    h.op("extensions.sources.refresh", json!({}));
    h.age(BUILT_IN_ID, 3500);
    h.op("extensions.sources.refresh", json!({}));
    assert_eq!(h.listed(BUILT_IN_ID)["broken"], Value::Null);
    h.age(BUILT_IN_ID, 100);
    h.op("extensions.sources.refresh", json!({}));
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["broken"], "source-signature-invalid");
    assert_eq!(listed["count"], 1);
    assert!(h.items().is_empty());
    // Every other code is broken at once.
    h.serve(URL, &k, b"not an index".to_vec());
    h.op("extensions.sources.refresh", json!({}));
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["broken"], "source-index-invalid");
    assert_eq!(listed["failing"], Value::Null);
}

#[test]
fn a_state_that_cannot_be_saved_is_not_fetched_again_at_once() {
    let k = Key::new();
    let h = host_with(&[], pinned(URL, &k));
    h.serve(URL, &k, index(&k, URL, 1, one(), None));
    // The data folder does not exist yet and cannot be made.
    let lock = |mode| {
        std::fs::set_permissions(h.dir.path(), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    lock(0o500);
    assert!(h.refreshing());
    h.sources.refresh_stale();
    let fetched = h.files.1.load(Ordering::SeqCst);
    assert!(fetched > 0);
    assert!(!h.refreshing());
    h.sources.refresh_stale();
    assert_eq!(h.files.1.load(Ordering::SeqCst), fetched);
    lock(0o700);
}

#[test]
fn alternating_failures_are_broken_after_a_week() {
    let (h, k) = shipped();
    let good = h.files.0.lock().unwrap().clone();
    for day in 0..8 {
        if day % 2 == 0 {
            h.files.0.lock().unwrap().clear();
        } else {
            let mut files = good.clone();
            files.insert(URL.into(), index(&k, URL, 6, one(), None));
            *h.files.0.lock().unwrap() = files;
        }
        h.op("extensions.sources.refresh", json!({}));
        let broken = h.listed(BUILT_IN_ID)["broken"].clone();
        assert_eq!(broken.is_null(), day < 7, "day {day}: {broken}");
        h.age(BUILT_IN_ID, 24 * 3600);
    }
}

#[test]
fn a_check_time_in_the_future_is_due() {
    let (h, _) = shipped();
    assert!(!h.refreshing());
    let mut state = h.sources.load().unwrap();
    state.sources[0].refreshed_unix = now() + 365 * 24 * 3600;
    h.sources.save(&state).unwrap();
    assert!(h.refreshing());
}

#[test]
fn certification_follows_the_build_on_the_next_good_check() {
    let (mygs, k) = (Key::new(), Key::new());
    let mut h = host(&[]);
    h.serve(URL, &k, index(&k, URL, 1, one(), Some(&mygs)));
    let id = h.add(URL);
    assert_eq!(h.listed(&id)["certified"], false);
    // The same bytes, checked by a build that has the certifying key.
    h.reopen(&[mygs.public()], None);
    h.op("extensions.sources.refresh", json!({"source": id}));
    assert_eq!(h.listed(&id)["certified"], true);
    assert_eq!(h.listed(&id)["accepted"], true);
    h.reopen(&[], None);
    h.op("extensions.sources.refresh", json!({"source": id}));
    assert_eq!(h.listed(&id)["certified"], false);
    assert_eq!(h.listed(&id)["accepted"], true);
}

#[test]
fn a_lower_serial_at_a_new_address_is_refused() {
    let (mut h, k) = shipped();
    let moved = "https://moved.example/index.json";
    h.reopen(&[], pinned(moved, &k));
    h.serve(moved, &k, index(&k, moved, 4, vec![], None));
    h.op("extensions.sources.refresh", json!({}));
    let listed = h.listed(BUILT_IN_ID);
    assert_eq!(listed["failing"], "source-rollback");
    assert_eq!(listed["count"], 1);
}

#[test]
fn times_from_a_clock_that_was_ahead_are_brought_back() {
    let (h, _) = shipped();
    let ahead = now() + 365 * 24 * 3600;
    let mut state = h.sources.load().unwrap();
    state.sources[0].failing = Some(Failing {
        code: "source-unreachable".into(),
        since_unix: ahead,
        first_unix: ahead,
    });
    h.sources.save(&state).unwrap();
    let failing = h.sources.load().unwrap().sources[0]
        .failing
        .clone()
        .unwrap();
    assert!(failing.since_unix <= now() && failing.first_unix <= now());
    h.sources.save_failed.store(ahead, Ordering::SeqCst);
    h.age(BUILT_IN_ID, 600);
    assert!(h.refreshing(), "a failed save from the future is ignored");
}

#[test]
fn a_repository_is_asked_once_what_it_says_about_itself() {
    let key = Key::new();
    let h = host(&[]);
    let listed = entry("a", "https://codeberg.org/o/r", "A");
    h.serve(URL, &key, index(&key, URL, 1, vec![listed], None));
    let id = h.add(URL);
    h.op("extensions.sources.accept", json!({"source": id}));
    let page = "https://codeberg.org/api/v1/repos/o/r";
    let answer = |url: &str, status: u16, location: Option<&str>, body: &[u8]| {
        let reply = ImageReply {
            status,
            location: location.map(str::to_owned),
            bytes: body.to_vec(),
        };
        h.images.replies.lock().unwrap().insert(url.into(), reply);
    };
    let live_at = |host: &str, address: &str| {
        let address = vec![address.parse().unwrap()];
        h.images.hosts.lock().unwrap().insert(host.into(), address);
    };
    live_at("codeberg.org", "192.168.7.1");
    answer("https://codeberg.org/api/v1/version", 200, None, b"{}");
    let inside = h.op(
        "extensions.store.about",
        json!({"repository": "codeberg.org/o/r"}),
    );
    assert!(inside["stars"].is_null(), "never into the owner's network");
    assert_eq!(*h.images.gets.lock().unwrap(), 0);
    live_at("codeberg.org", "203.0.114.9");
    live_at("router.example", "192.168.7.1");
    let away = Some("https://router.example/secret");
    answer(
        "https://codeberg.org/api/v1/repos/o/r/releases?limit=50",
        302,
        away,
        b"",
    );
    answer("https://router.example/secret", 200, None, b"[]");
    answer(page, 200, None, br#"{"stars_count": 4}"#);
    let ask = |repository| h.op("extensions.store.about", json!({"repository": repository}));
    let told = ask("codeberg.org/o/r");
    assert_eq!((&told["ok"], &told["stars"]), (&json!(true), &json!(4)));
    let replies = || {
        h.images
            .replies
            .lock()
            .unwrap()
            .contains_key("https://router.example/secret")
    };
    assert!(replies(), "a redirect into it is not followed");
    // Each reply here is given once.
    assert_eq!(ask("codeberg.org/o/r")["stars"], 4, "kept");
    assert_eq!(ask("codeberg.org/x/y")["code"], "source-unknown");
}

#[test]
#[ignore = "asks real repositories"]
fn real_repositories_answer_the_checked_fetch() {
    let mut h = host(&[]);
    h.sources.image_fetch = Arc::new(CurlImages::default());
    for url in [
        "https://git.magicbean.dev/MagicBeanDev/Longshot",
        "https://github.com/hooxielooxie/Rekarina",
    ] {
        let repo = mygs_extension::install::parse_repo_url(url).unwrap();
        let about =
            mygs_extension::about::read(&Checked(&h.sources), GITHUB_API, GITHUB_RAW, &repo);
        println!("{url}: {:?} {}", about.stars, about.releases.len());
        assert!(about.stars.is_some() && about.readme.is_some(), "{url}");
    }
}
