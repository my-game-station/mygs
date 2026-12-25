//! A recomp whose release has another launcher file than the one confirmed: the host lists the
//! changes and installs after a yes for exactly that file.
use super::*;

const URL: &str = "https://github.com/o/Sample_Recomp";
const PLAIN: &[(&str, &[u8], u32)] = &[("ExampleGame", b"#!/bin/sh\necho new\n", 0o755)];

/// The repository's file: a game that needs no setup, so it plays once installed.
fn shown_json() -> String {
    json!({"format": 1, "name": "Example Recomp", "start": {"program": ["ExampleGame"]}})
        .to_string()
}

/// The release's own file: `start` gets an argument and a variable.
fn own_json(argument: &str) -> String {
    let mut own: Value = serde_json::from_str(&shown_json()).unwrap();
    own["start"]["args"] = json!([argument]);
    own["start"]["env"] = json!({"LD_PRELOAD": "x.so"});
    own.to_string()
}

fn publish(base: &Path, sha: char, tag: &str, own: &str, files: &[(&str, &[u8], u32)]) -> PathBuf {
    publish_recomp_release_with_archive(
        base,
        "o",
        "Sample_Recomp",
        &sha.to_string().repeat(40),
        tag,
        false,
        &shown_json(),
        own,
        true,
        files,
    )
}

async fn serve(f: Fixture, gh: &Path) -> Host {
    let config = fixture_installer_config(gh.to_path_buf());
    sockets_up(start_full(f, false, None, None, timing(), config)).await
}

fn expected_changes(own: &str, argument: &str) -> Value {
    json!({
        "file": sha256_hex(own),
        "against": "shown",
        "items": [
            {"kind": "arguments", "step": "start", "label": null, "old": null, "new": argument, "cut": false, "setting": null, "option": null},
            {"kind": "environment", "step": "start", "label": "LD_PRELOAD", "old": null, "new": "x.so", "cut": false, "setting": null, "option": null},
        ],
        "more": 0,
        "settings": 0
    })
}

/// Every file below `root` with its bytes.
pub(super) fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn a_direct_install_asks_and_takes_a_yes_for_that_file() {
    let f = fixture();
    let location = recomp_location(&f);
    let own = own_json("--fast");
    let hash = sha256_hex(&own);
    let gh = publish(&f.base, 'a', "1.0.0", &own, PLAIN);
    let mut host = serve(f, &gh).await;
    let install = |accept: Option<&str>| {
        let mut request = json!({"type": "extensions.install", "url": URL,
            "confirm_runs_as_user": true});
        if let Some(hash) = accept {
            request["accept_file"] = json!(hash);
        }
        request
    };
    let asked = json!({
        "ok": false, "code": "recomp-file-changed", "error": "recomp-file-changed",
        "changes": expected_changes(&own, "--fast")
    });
    let nothing_installed = || {
        assert!(!location.join("Recomps/sample-recomp").exists());
        assert!(!location.join("Recomps/sample-recomp.staging").exists());
    };

    for bad in [
        json!(hash.to_uppercase()),
        json!(&hash[1..]),
        json!(format!("{hash}0")),
        json!(""),
        json!(1),
        json!(null),
    ] {
        let mut request = install(None);
        request["accept_file"] = bad;
        let reply = host.agreed_op(request).await;
        assert_eq!(reply, json!({"ok": false, "error": "Invalid request."}));
    }
    // A release that was not inspected is not asked about, with a yes or without.
    let reply = host.op(install(Some(&hash))).await;
    assert_eq!(reply["error"]["code"], "release-changed", "{reply}");
    assert!(reply.get("changes").is_none(), "{reply}");
    // A yes before the question does not count, nor does one for another file.
    assert_eq!(host.agreed_op(install(Some(&hash))).await, asked);
    assert_eq!(host.agreed_op(install(Some(&"0".repeat(64)))).await, asked);
    assert_eq!(host.agreed_op(install(None)).await, asked);
    nothing_installed();

    // The same file in another package, or at another commit, is a new question.
    let other: &[(&str, &[u8], u32)] = &[("ExampleGame", b"#!/bin/sh\necho two\n", 0o755)];
    publish(&host.f.base, 'a', "1.0.0", &own, other);
    assert_eq!(host.agreed_op(install(Some(&hash))).await, asked);
    publish(&host.f.base, 'b', "1.0.0", &own, other);
    assert_eq!(host.agreed_op(install(Some(&hash))).await, asked);
    nothing_installed();

    let installed = host.agreed_op(install(Some(&hash))).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let version = host.f.inputs.extensions.join("sample-recomp/1.0.0");
    for folder in [version, location.join("Recomps/sample-recomp")] {
        let file = fs::read_to_string(folder.join("recomplauncher.json")).unwrap();
        assert_eq!(file, own);
    }

    // The yes was for one install.
    let before = tree(&location);
    let mut repair = install(Some(&hash));
    repair["repair"] = json!(true);
    assert_eq!(host.agreed_op(repair.clone()).await, asked);
    assert_eq!(tree(&location), before);
    let repaired = host.agreed_op(repair).await;
    assert_eq!(repaired["ok"], true, "{repaired}");
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_waits_for_the_owner_and_changes_nothing_before_a_yes() {
    let f = fixture();
    local_host_profile(&f);
    let location = recomp_location(&f);
    let shown = shown_json();
    let old: &[(&str, &[u8], u32)] = &[("ExampleGame", b"#!/bin/sh\necho old\n", 0o755)];
    let gh = publish(&f.base, 'a', "1.0.0", &shown, old);
    let mut host = serve(f, &gh).await;
    let (_, installed) = recomp_inspect_and_install(&host, URL).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let install = location.join("Recomps/sample-recomp");
    put(&install, "saves/keep.sav", b"keep");
    let extension = host.f.inputs.extensions.join("sample-recomp");
    let before = (tree(&location), tree(&extension));

    let own = own_json("--fast");
    let changes = expected_changes(&own, "--fast");
    let hash = sha256_hex(&own);
    publish(&host.f.base, 'b', "2.0.0", &own, PLAIN);
    let update = json!({"type": "extensions.install_release", "id": "sample-recomp",
        "tag": "2.0.0", "confirm_runs_as_user": true});
    let started = host.agreed_op(update.clone()).await;
    let id = started["job_id"].as_str().unwrap().to_owned();
    let waiting = |job: &Value| {
        assert_eq!(job["last_error_code"], "recomp-file-changed", "{job}");
        assert_eq!(job["changes"], changes, "{job}");
        assert_eq!((tree(&location), tree(&extension)), before);
    };
    waiting(&job_in_phase(&host, &id, "needs_owner", None).await);

    // Still the old version, and playable.
    let list = host.op(json!({"type": "extensions.list"})).await;
    let entries = list["extensions"].as_array().unwrap();
    let entry = entries.iter().find(|e| e["id"] == "sample-recomp").unwrap();
    assert_eq!(entry["version"], "1.0.0", "{entry}");
    let reload = json!({"type": "reload-library", "wait": true});
    assert_eq!(host.op(reload).await, json!({"ok": true}));
    let game = recomp_game_id("sample-recomp");
    let (resolved, _) =
        launch_resolver::resolve_local_planned(&host.api(), &local_client(), &game, None, None)
            .await
            .unwrap();
    let program = fs::canonicalize(install.join("ExampleGame")).unwrap();
    assert_eq!(resolved.executable, program);

    // A paired device sees the code alone, and cannot say yes.
    {
        let (status, jobs) = paired_job_request(&host, "GET", "/mygs/v1/jobs", json!(null)).await;
        assert_eq!(status, 200, "{jobs}");
        let rows = jobs["jobs"].as_array().unwrap();
        let job = rows.iter().find(|job| job["id"] == *id).unwrap();
        assert_eq!(job["last_error_code"], "recomp-file-changed", "{job}");
        let text = jobs.to_string();
        for hidden in ["changes", "question", "LD_PRELOAD", hash.as_str()] {
            assert!(!text.contains(hidden), "{hidden}: {text}");
        }
    }
    let yes = json!({"id": id, "accept_file": hash});
    for path in [
        "/mygs/v1/jobs/resume".to_owned(),
        "/mygs/v1/jobs/pause".to_owned(),
        "/mygs/v1/jobs/cancel".to_owned(),
        format!("/mygs/v1/jobs/{id}/cancel"),
    ] {
        let mut body = yes.clone();
        if path.starts_with("/mygs") {
            body.as_object_mut().unwrap().remove("id");
        }
        let (status, reply) = paired_job_request(&host, "POST", &path, body).await;
        assert_eq!(status, 400, "{path}: {reply}");
    }
    waiting(&job_in_phase(&host, &id, "needs_owner", None).await);

    // Its resume or pause would take the question away while the owner answers it.
    for path in ["/mygs/v1/jobs/resume", "/mygs/v1/jobs/pause"] {
        let (status, reply) = paired_job_request(&host, "POST", path, json!({"id": id})).await;
        let refused = (403, &json!("owner-only"));
        assert_eq!((status, &reply["error"]), refused, "{path}: {reply}");
    }
    let list = host.op(json!({"type": "jobs.list"})).await;
    let job = list["jobs"].as_array().unwrap().iter();
    let job = job.clone().find(|job| job["id"] == *id).unwrap();
    assert_eq!(job["phase"]["state"], "needs_owner", "{job}");
    waiting(job);

    // Without a yes, or with one for another file, it runs and asks again.
    for accept in [None, Some("0".repeat(64))] {
        let mut resume = json!({"type": "jobs.resume", "id": id});
        if let Some(hash) = accept {
            resume["accept_file"] = json!(hash);
        }
        assert_eq!(host.op(resume).await, json!({"ok": true}));
        waiting(&job_in_phase(&host, &id, "needs_owner", None).await);
    }
    let bad = json!({"type": "jobs.resume", "id": id, "accept_file": "yes"});
    let reply = host.op(bad).await;
    assert_eq!(reply, json!({"ok": false, "error": "Invalid request."}));

    // The question outlives the host.
    host.shutdown().await.unwrap();
    let Host { f, .. } = host;
    let mut host = serve(f, &gh).await;
    waiting(&job_in_phase(&host, &id, "needs_owner", None).await);
    let mut yes = yes;
    yes["type"] = json!("jobs.resume");
    assert_eq!(host.op(yes.clone()).await, json!({"ok": true}));
    let done = finished_job(&host, &id).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    for gone in ["changes", "accepted", "question"] {
        assert!(done.get(gone).is_none() && done["payload"].get(gone).is_none());
    }
    for folder in [extension.join("2.0.0"), install.clone()] {
        let file = fs::read_to_string(folder.join("recomplauncher.json")).unwrap();
        assert_eq!(file, own);
    }
    assert_eq!(fs::read(install.join("saves/keep.sav")).unwrap(), b"keep");
    // An ended job takes no yes.
    let reply = host.op(yes).await;
    assert_eq!(reply["ok"], false, "{reply}");
    host.shutdown().await.unwrap();
}

/// The yes names one file of one release: a release that changed meanwhile asks again, and a
/// cancelled job takes its question with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_does_not_cover_what_the_release_became() {
    let f = fixture();
    let location = recomp_location(&f);
    let gh = publish(&f.base, 'a', "1.0.0", &own_json("--one"), PLAIN);
    let mut host = serve(f, &gh).await;
    let start = json!({"type": "extensions.install_release", "url": URL, "tag": "1.0.0",
        "confirm_runs_as_user": true});
    let started = host.agreed_op(start.clone()).await;
    let id = started["job_id"].as_str().unwrap().to_owned();
    let resume = |id: &str, own: &str| {
        json!({"type": "jobs.resume", "id": id,
        "accept_file": sha256_hex(own)})
    };
    let asked = async |host: &Host, id: &str, argument: &str| {
        let job = job_in_phase(host, id, "needs_owner", None).await;
        let changes = expected_changes(&own_json(argument), argument);
        assert_eq!(job["changes"], changes, "{job}");
        assert!(!location.join("Recomps/sample-recomp").exists());
    };
    asked(&host, &id, "--one").await;

    // Another package, then the same one at another commit: not what was agreed to.
    let other: &[(&str, &[u8], u32)] = &[("ExampleGame", b"other", 0o755)];
    let mut id = id;
    for (sha, files) in [('a', other), ('b', PLAIN)] {
        publish(&host.f.base, sha, "1.0.0", &own_json("--one"), files);
        let reply = host.op(resume(&id, &own_json("--one"))).await;
        assert_eq!(reply, json!({"ok": true}));
        let ended = finished_job(&host, &id).await;
        assert_eq!(ended["last_error_code"], "release-changed", "{ended}");
        assert!(ended.get("changes").is_none(), "{ended}");
        assert!(!location.join("Recomps/sample-recomp").exists());
        // Agreed to as it is now, it asks again; the earlier yes does not count.
        let started = host.agreed_op(start.clone()).await;
        id = started["job_id"].as_str().unwrap().to_owned();
        asked(&host, &id, "--one").await;
    }
    // A yes for another file asks again.
    host.op(resume(&id, &own_json("--two"))).await;
    asked(&host, &id, "--one").await;

    host.op(json!({"type": "jobs.cancel", "id": id})).await;
    let cancelled = finished_job(&host, &id).await;
    assert!(cancelled.get("changes").is_none(), "{cancelled}");
    let reply = host.op(resume(&id, &own_json("--one"))).await;
    assert_eq!(reply, json!({"ok": false, "error": "Invalid request."}));
    let again = host.op(json!({"type": "jobs.resume", "id": id})).await;
    let id = again["id"].as_str().unwrap().to_owned();
    asked(&host, &id, "--one").await;
    host.op(resume(&id, &own_json("--one"))).await;
    let done = finished_job(&host, &id).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    host.shutdown().await.unwrap();
}

/// A yes is for the run it starts: one that is paused, or cut off by a stop of the host, installs
/// nothing and the owner is asked again.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_stops_takes_the_yes_with_it() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let f = fixture();
    let location = recomp_location(&f);
    let own = own_json("--fast");
    let gh = publish(&f.base, 'a', "1.0.0", &own, PLAIN);
    let open = Arc::new(AtomicBool::new(true));
    let started = Arc::new(AtomicBool::new(false));
    let _release = OpenOnDrop(open.clone());
    let config = || {
        let mut config = fixture_installer_config(gh.clone());
        config.fetch = Arc::new(CancellableFetch {
            inner: DirFetch(gh.clone()),
            open: open.clone(),
            started: started.clone(),
        });
        config
    };
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config())).await;
    let start = json!({"type": "extensions.install_release", "url": URL, "tag": "1.0.0",
        "confirm_runs_as_user": true});
    let id = host.agreed_op(start).await["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let asked = async |host: &Host, id: &str| {
        let job = job_in_phase(host, id, "needs_owner", None).await;
        assert_eq!(job["changes"], expected_changes(&own, "--fast"), "{job}");
        assert!(!location.join("Recomps/sample-recomp").exists());
    };
    // Say yes, and stop at the download of the run it starts.
    let accept = async |host: &Host, id: &str| {
        open.store(false, SeqCst);
        started.store(false, SeqCst);
        let yes = json!({"type": "jobs.resume", "id": id, "accept_file": sha256_hex(&own)});
        assert_eq!(host.op(yes).await, json!({"ok": true}));
        let job = job_in_phase(host, id, "running", Some(7)).await;
        assert!(job["payload"]["accepted"].is_object(), "{job}");
    };
    asked(&host, &id).await;
    accept(&host, &id).await;
    let paused = host.op(json!({"type": "jobs.pause", "id": id})).await;
    assert_eq!(paused["ok"], true, "{paused}");
    job_in_phase(&host, &id, "paused_by_user", None).await;
    open.store(true, SeqCst);
    host.op(json!({"type": "jobs.resume", "id": id})).await;
    asked(&host, &id).await;

    accept(&host, &id).await;
    host.shutdown().await.unwrap();
    open.store(true, SeqCst);
    let Host { f, .. } = host;
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config())).await;
    let ended = finished_job(&host, &id).await;
    assert_eq!(ended["phase"]["state"], "failed", "{ended}");
    assert!(ended["payload"].get("accepted").is_none(), "{ended}");
    assert!(!location.join("Recomps/sample-recomp").exists());
    let again = host.op(json!({"type": "jobs.resume", "id": id})).await;
    let id = again["id"].as_str().unwrap();
    asked(&host, id).await;
    // A cancel is a no, which a paired device may give.
    let cancel = json!({"id": id});
    let (status, reply) = paired_job_request(&host, "POST", "/mygs/v1/jobs/cancel", cancel).await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(finished_job(&host, id).await["phase"]["state"], "cancelled");
    host.shutdown().await.unwrap();
}

/// A job names a release without a package and a repository without a launcher file as the direct
/// install does.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_names_what_a_release_lacks() {
    let f = fixture();
    recomp_location(&f);
    let shown = shown_json();
    let gh = publish(&f.base, 'a', "1.0.0", &shown, PLAIN);
    let release = gh.join("api/repos/o/Sample_Recomp/releases/tags/1.0.0/_");
    let mut empty: Value = serde_json::from_slice(&fs::read(&release).unwrap()).unwrap();
    empty["assets"] = json!([]);
    let mut host = serve(f, &gh).await;
    let raw = gh.join(format!("raw/o/Sample_Recomp/{}", "a".repeat(40)));
    let agreed = host
        .agree(&json!({"type": "extensions.install", "url": URL}))
        .await;
    for (tag, code) in [
        ("9.9.9", "release-missing"),
        ("1.0.0", "release-package-missing"),
        ("1.0.0", "extension-manifest-missing"),
    ] {
        match code {
            "release-package-missing" => fs::write(&release, empty.to_string()).unwrap(),
            "extension-manifest-missing" => fs::remove_dir_all(&raw).unwrap(),
            _ => put(
                &gh,
                "api/repos/o/Sample_Recomp/commits/9.9.9/_",
                format!("{{\"sha\":\"{}\"}}", "a".repeat(40)).as_bytes(),
            ),
        }
        let mut agreed = agreed.clone();
        agreed["tag"] = json!(tag);
        let started = host
            .op(
                json!({"type": "extensions.install_release", "url": URL, "tag": tag,
                "confirm_runs_as_user": true, "agreed": agreed}),
            )
            .await;
        let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
        assert_eq!(job["phase"]["state"], "failed", "{job}");
        assert_eq!(job["last_error_code"], code, "{job}");
        assert_eq!(job["last_error"], "unsupported", "{job}");
    }
    host.shutdown().await.unwrap();
}

/// The owner's no holds for every device: a paired one cannot run the install again, whatever
/// the project publishes under that tag since. The owner still can.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_never_starts_an_install_the_owner_refused() {
    let f = fixture();
    local_host_profile(&f);
    let location = recomp_location(&f);
    let gh = publish(&f.base, 'a', "1.0.0", &own_json("--fast"), PLAIN);
    let mut host = serve(f, &gh).await;
    let inspected = host
        .op(json!({"type": "extensions.inspect", "url": URL}))
        .await;
    assert_eq!(inspected["ok"], true, "{inspected}");
    let started = host
        .agreed_op(
            json!({"type": "extensions.install_release", "url": URL, "tag": "1.0.0",
            "confirm_runs_as_user": true}),
        )
        .await;
    let id = started["job_id"].as_str().unwrap().to_owned();
    job_in_phase(&host, &id, "needs_owner", None).await;
    let no = host.op(json!({"type": "jobs.cancel", "id": id})).await;
    assert_eq!(no["ok"], true, "{no}");
    job_in_phase(&host, &id, "cancelled", None).await;

    // The tag now holds a release that asks nothing.
    publish(&host.f.base, 'b', "1.0.0", &shown_json(), PLAIN);
    let before = tree(&location);
    for action in ["resume", "pause"] {
        let path = format!("/mygs/v1/jobs/{action}");
        let reply = paired_job_request(&host, "POST", &path, json!({"id": id})).await;
        assert_eq!(reply, (403, json!({"error": "owner-only"})), "{action}");
    }
    let (_, shown) = paired_job_request(&host, "GET", "/mygs/v1/jobs", json!(null)).await;
    let may = json!({"resume": false, "pause": false});
    assert_eq!(shown["jobs"][0]["may"], may, "{shown}");
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 1, "{jobs}");
    assert!(jobs["jobs"][0].get("may").is_none(), "{jobs}");
    assert_eq!(tree(&location), before);
    assert!(!location.join("Recomps/sample-recomp").exists());

    let again = host.op(json!({"type": "jobs.resume", "id": id})).await;
    assert_eq!(again["ok"], true, "{again}");
    host.shutdown().await.unwrap();
}
