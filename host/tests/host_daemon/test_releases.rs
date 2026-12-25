//! A project with only pre-releases: the mark in every reply, its updates, and that only the
//! owner installs one.
use super::*;

const URL: &str = "https://github.com/o/Sample_Recomp";
const FILES: &[(&str, &[u8], u32)] = &[("ExampleGame", b"#!/bin/sh\necho game\n", 0o755)];

fn launcher(arguments: &[&str]) -> String {
    json!({"format": 1, "name": "Example Recomp",
        "start": {"program": ["ExampleGame"], "args": arguments}})
    .to_string()
}

fn publish(base: &Path, sha: char, tag: &str, prerelease: bool, own: &str) -> PathBuf {
    publish_recomp_release_with_archive(
        base,
        "o",
        "Sample_Recomp",
        &sha.to_string().repeat(40),
        tag,
        prerelease,
        &launcher(&[]),
        own,
        true,
        FILES,
    )
}

async fn listed(host: &Host) -> Value {
    let list = host.op(json!({"type": "extensions.list"})).await;
    let all = list["extensions"].as_array().unwrap();
    all.iter()
        .find(|e| e["id"] == "sample-recomp")
        .unwrap()
        .clone()
}

fn inspect(url: &str) -> Value {
    json!({"type": "extensions.inspect", "url": url, "test_releases": true})
}

/// The install of what `inspected` showed, as an app that marks test releases sends it.
fn install_of(inspected: &Value) -> Value {
    let summary = &inspected["summary"];
    json!({"type": "extensions.install", "url": summary["url"], "agreed": summary["agreed"],
        "confirm_runs_as_user": true})
}

async fn inspect_and_install(host: &Host, url: &str) -> (Value, Value) {
    let inspected = host.op(inspect(url)).await;
    assert_eq!(inspected["ok"], true, "{inspected}");
    let installed = host.op(install_of(&inspected)).await;
    (inspected, installed)
}

/// Turn every release of `o/<repo>` into a test release.
pub(super) fn only_tests(gh: &Path, repo: &str) {
    let _ = fs::remove_file(gh.join(format!("api/repos/o/{repo}/releases/latest/_")));
    mark_all(gh, repo, true);
}

pub(super) fn mark_all(gh: &Path, repo: &str, prerelease: bool) {
    let releases = gh.join(format!("api/repos/o/{repo}/releases"));
    let list = gh.join(format!("api/repos/o/{repo}/releases?per_page=100/_"));
    let mut all: Vec<Value> = serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
    for release in &mut all {
        release["prerelease"] = json!(prerelease);
        let tag = release["tag_name"].as_str().unwrap();
        fs::write(releases.join(format!("tags/{tag}/_")), release.to_string()).unwrap();
    }
    fs::write(&list, json!(all).to_string()).unwrap();
}

/// A default branch without a source build, as every real repository has a branch.
fn default_branch(gh: &Path, repo: &str) {
    put(
        gh,
        &format!("api/repos/o/{repo}/_"),
        br#"{"default_branch":"main"}"#,
    );
    let commit = format!(r#"{{"sha":"{SHA}"}}"#);
    put(
        gh,
        &format!("api/repos/o/{repo}/commits/main/_"),
        commit.as_bytes(),
    );
}

fn code(reply: &Value) -> &Value {
    assert_eq!(reply["ok"], false, "{reply}");
    &reply["error"]["code"]
}

async fn check(host: &Host) -> Value {
    let reply = host
        .op(json!({"type": "extensions.check_updates", "id": "sample-recomp"}))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply["updates"]["sample-recomp"].clone()
}

async fn notices(host: &Host) -> Vec<Value> {
    let all = host.op(json!({"type": "notifications.list"})).await;
    let all = all["notifications"].as_array().unwrap().iter();
    all.filter(|n| n["key"] == "extension-update:sample-recomp" && n["resolved"] == false)
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_release_is_marked_from_the_confirmation_to_the_first_stable_release() {
    let f = fixture();
    recomp_location(&f);
    let gh = publish(&f.base, 'a', "1.0.0-beta.1", true, &launcher(&[]));
    let config = fixture_installer_config(gh.clone());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (inspected, installed) = inspect_and_install(&host, URL).await;
    assert_eq!(inspected["summary"]["prerelease"], true, "{inspected}");
    assert_eq!(installed["version"], "1.0.0-beta.1", "{installed}");
    let entry = listed(&host).await;
    assert_eq!(entry["prerelease"], true, "{entry}");
    assert_eq!(entry["update"]["prerelease"], false, "{entry}");
    // The always present field on an extension that is none.
    let list = host.op(json!({"type": "extensions.list"})).await;
    let other = list["extensions"].as_array().unwrap().iter();
    let other = other.clone().find(|e| e["id"] == "testemu").unwrap();
    assert_eq!(other["prerelease"], false, "{other}");

    publish(&host.f.base, 'b', "1.0.0-beta.2", true, &launcher(&[]));
    let update = check(&host).await;
    assert_eq!(
        (
            &update["available"],
            &update["version"],
            &update["prerelease"]
        ),
        (&json!(true), &json!("1.0.0-beta.2"), &json!(true)),
        "{update}"
    );
    let releases = host
        .op(json!({"type": "extensions.releases", "id": "sample-recomp"}))
        .await;
    assert_eq!(
        releases["channel"], "stable",
        "the choice stays: {releases}"
    );
    assert_eq!(releases["update"]["prerelease"], true, "{releases}");
    assert_eq!(listed(&host).await["update"]["prerelease"], true);
    // A paired device reads the same marks.
    let request = json!({"method": "GET", "path": "/mygs/v1/extensions"});
    let (_, _, body) = host.api_call(request).await;
    let routed: Value = serde_json::from_slice(&body).unwrap();
    let all = routed["extensions"].as_array().unwrap();
    let entry = all.iter().find(|e| e["id"] == "sample-recomp").unwrap();
    assert_eq!(
        (&entry["prerelease"], &entry["update"]["prerelease"]),
        (&json!(true), &json!(true))
    );
    let posted = notices(&host).await;
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(posted[0]["body"], "Test release");
    assert_eq!(posted[0]["action"]["target"]["prerelease"], true);

    // The project makes the installed release a stable one: the mark goes with the check.
    let list = gh.join("api/repos/o/Sample_Recomp/releases?per_page=100/_");
    let before = fs::read(&list).unwrap();
    let mut all: Vec<Value> = serde_json::from_slice(&before).unwrap();
    all[1]["prerelease"] = json!(false);
    fs::write(&list, json!(all).to_string()).unwrap();
    assert_eq!(check(&host).await["available"], false);
    assert_eq!(listed(&host).await["prerelease"], false);
    fs::write(&list, before).unwrap();
    check(&host).await;
    assert_eq!(listed(&host).await["prerelease"], true);

    // The first stable release, with a lower version.
    publish(&host.f.base, 'c', "0.1.0", false, &launcher(&[]));
    let update = check(&host).await;
    assert_eq!(
        (
            &update["available"],
            &update["version"],
            &update["prerelease"]
        ),
        (&json!(true), &json!("0.1.0"), &json!(false)),
        "{update}"
    );
    assert_eq!(notices(&host).await[0]["body"], "Stable channel");
    let started = host
        .agreed_op(
            json!({"type": "extensions.install_release", "id": "sample-recomp", "tag": "0.1.0",
            "confirm_runs_as_user": true}),
        )
        .await;
    let done = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    let entry = listed(&host).await;
    assert_eq!(
        (&entry["version"], &entry["prerelease"]),
        (&json!("0.1.0"), &json!(false)),
        "{entry}"
    );
    host.shutdown().await.unwrap();
}

/// An update to a test release goes through the question of a changed recomplauncher.json.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_to_a_test_release_with_another_launcher_file_asks() {
    let f = fixture();
    recomp_location(&f);
    let gh = publish(&f.base, 'a', "1.0.0-beta.1", true, &launcher(&[]));
    let config = fixture_installer_config(gh);
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (_, installed) = inspect_and_install(&host, URL).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let own = launcher(&["--fast"]);
    publish(&host.f.base, 'b', "1.0.0-beta.2", true, &own);
    let tag = check(&host).await["tag"].clone();
    assert_eq!(tag, "1.0.0-beta.2");
    let started = host
        .agreed_op(
            json!({"type": "extensions.install_release", "id": "sample-recomp", "tag": tag,
            "confirm_runs_as_user": true}),
        )
        .await;
    let id = started["job_id"].as_str().unwrap().to_owned();
    let job = job_in_phase(&host, &id, "needs_owner", None).await;
    assert_eq!(job["last_error_code"], "recomp-file-changed", "{job}");
    assert_eq!(job["changes"]["items"][0]["new"], "--fast", "{job}");
    assert_eq!(listed(&host).await["version"], "1.0.0-beta.1");
    let yes = json!({"type": "jobs.resume", "id": id, "accept_file": sha256_hex(&own)});
    assert_eq!(host.op(yes).await, json!({"ok": true}));
    let done = finished_job(&host, &id).await;
    assert_eq!(done["phase"]["state"], "completed", "{done}");
    let entry = listed(&host).await;
    assert_eq!(
        (&entry["version"], &entry["prerelease"]),
        (&json!("1.0.0-beta.2"), &json!(true)),
        "{entry}"
    );
    host.shutdown().await.unwrap();
}

/// Nothing installs an extension release without the owner: the update loop, a restart, a
/// channel change and automatic game updates only offer it.
#[tokio::test(flavor = "multi_thread")]
async fn a_test_release_is_only_offered_until_the_owner_installs_it() {
    let quick = |gh: &Path| {
        let checks = host_daemon::extension_updates::CheckTiming {
            first: Duration::from_millis(100),
            every: Duration::from_millis(1500),
            retry: Duration::from_millis(100),
        };
        host_daemon::extensions::InstallerConfig {
            checks: checks.clone(),
            game_checks: checks,
            ..fixture_installer_config(gh.to_path_buf())
        }
    };
    let f = fixture();
    recomp_location(&f);
    let gh = publish(&f.base, 'a', "1.0.0-beta.1", true, &launcher(&[]));
    let config = quick(&gh);
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (_, installed) = inspect_and_install(&host, URL).await;
    assert_eq!(installed["ok"], true, "{installed}");
    let game = recomp_game_id("sample-recomp");
    put(
        &host.f.base,
        "compatibility-games.json",
        json!({game: {"automaticUpdates": true}})
            .to_string()
            .as_bytes(),
    );
    publish(&host.f.base, 'b', "1.0.0-beta.2", true, &launcher(&[]));
    for restarted in [false, true] {
        let deadline = Instant::now() + Duration::from_secs(20);
        // The loop's own check after the start: no request asks for it.
        let checked = |entry: &Value| entry["update"]["checked_at"].clone();
        let before = checked(&listed(&host).await);
        loop {
            let entry = listed(&host).await;
            if entry["update"]["available"] == true && (!restarted || checked(&entry) != before) {
                break;
            }
            assert!(Instant::now() < deadline, "never offered: {entry}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let set =
            json!({"type": "extensions.set_channel", "id": "sample-recomp", "channel": "beta"});
        assert_eq!(host.op(set).await["update"]["prerelease"], true);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let entry = listed(&host).await;
        assert_eq!(entry["version"], "1.0.0-beta.1", "{entry}");
        let jobs = host.op(json!({"type": "jobs.list"})).await;
        assert_eq!(jobs["jobs"], json!([]), "{jobs}");
        if !restarted {
            host.shutdown().await.unwrap();
            let Host { f, .. } = host;
            host = sockets_up(start_full(f, false, None, None, timing(), quick(&gh))).await;
        }
    }
    host.shutdown().await.unwrap();
}

/// An app that does not ask for test releases sees what it saw before they were offered.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_app_is_not_given_a_test_release() {
    let mut host = store_host("newemu").await;
    let gh = host.f.base.join("fx-newemu/gh");
    default_branch(&gh, "r");
    let direct = json!({"type": "extensions.inspect", "url": "https://github.com/o/r"});
    let store = json!({"type": "extensions.store.inspect", "repository": "github.com/o/r"});
    let with = |request: &Value, flag: Value| {
        let mut request = request.clone();
        request["test_releases"] = flag;
        request
    };
    for request in [&direct, &store] {
        let plain = host.op(request.clone()).await;
        assert_eq!(plain["summary"]["prerelease"], false, "{plain}");
        assert_eq!(plain["summary"]["tag"], "v0.1.0", "{plain}");
        assert_eq!(host.op(with(request, json!(true))).await, plain);
        let bad = host.op(with(request, json!("yes"))).await;
        assert_eq!(bad, json!({"ok": false, "error": "Invalid request."}));
    }
    only_tests(&gh, "r");
    // GitHub serves the file under the tag as well as under its commit.
    let text = fs::read(gh.join(format!("raw/o/r/{SHA}/myextension.toml/_"))).unwrap();
    put(&gh, "raw/o/r/v0.1.0/myextension.toml/_", &text);
    for request in [&direct, &store] {
        for flag in [json!(null), json!(false)] {
            let refused = host.op(with(request, flag)).await;
            assert_eq!(code(&refused), "release-missing", "{refused}");
        }
        let refused = host.op(request.clone()).await;
        assert_eq!(code(&refused), "release-missing", "{refused}");
        let shown = host.op(with(request, json!(true))).await;
        assert_eq!(shown["summary"]["prerelease"], true, "{shown}");
        // No channel of this manifest takes a test release.
        assert_eq!(
            shown["releases"],
            json!([{"tag": "v0.1.0", "version": "0.1.0", "channel": null,
                "published_at": "2026-11-01T00:00:00Z", "prerelease": true, "installable": true,
                "notes_url": "https://github.com/o/r/releases/tag/v0.1.0"}])
        );
    }
    // Its install has nothing that was agreed to.
    let refused = host.op(store_install()).await;
    assert_eq!(code(&refused), "release-changed", "{refused}");
    assert!(!host.f.inputs.extensions.join("newemu/.current").exists());
    host.shutdown().await.unwrap();
}

/// What is installed is the release that was shown: its commit, its tag and its mark.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_that_changed_since_the_confirmation_is_refused() {
    let mut host = store_host("newemu").await;
    let base = host.f.base.clone();
    let gh = base.join("fx-newemu/gh");
    let shown = host.op(inspect("https://github.com/o/r")).await;
    let direct = install_of(&shown);
    let mut store = direct.clone();
    store["store"] = json!({"source": "src1", "repository": "github.com/o/r"});
    let current = host.f.inputs.extensions.join("newemu/.current");
    let refused = async |what: &str, expected: &str| {
        for request in [&direct, &store] {
            let reply = host.op(request.clone()).await;
            assert_eq!(code(&reply), expected, "{what}: {reply}");
        }
        assert!(!current.exists(), "{what}");
    };
    let commit = gh.join("api/repos/o/r/commits/v0.1.0/_");
    let moved = "b".repeat(40);
    let before = fs::read(&commit).unwrap();
    fs::write(&commit, format!(r#"{{"sha":"{moved}"}}"#)).unwrap();
    let raw = |sha: &str| gh.join(format!("raw/o/r/{sha}/myextension.toml/_"));
    fs::create_dir_all(raw(&moved).parent().unwrap()).unwrap();
    fs::copy(raw(SHA), raw(&moved)).unwrap();
    refused("another commit", "release-changed").await;
    let sentence = "The repository changed since it was inspected. Inspect it again.";
    assert_eq!(
        host.op(direct.clone()).await,
        json!({"ok": false, "message": sentence,
            "error": {"category": "conflict", "code": "release-changed", "message": sentence}})
    );
    fs::write(&commit, before).unwrap();
    only_tests(&gh, "r");
    refused("the same tag is a test release now", "release-changed").await;
    publish_release(&base, "newemu", "0.2.0", SHA, false);
    refused("a newer release of the same commit", "release-changed").await;
    default_branch(&gh, "r");
    fs::remove_file(gh.join("api/repos/o/r/releases/latest/_")).unwrap();
    fs::write(gh.join("api/repos/o/r/releases?per_page=100/_"), "[]").unwrap();
    refused("no release left", "release-missing").await;

    // The same release with another file in its package.
    put(&base, "fx-newemu/tree/other", b"other");
    publish_release(&base, "newemu", "0.1.0", SHA, false);
    refused("the same release with another package", "release-changed").await;
    let direct = install_of(&host.op(inspect("https://github.com/o/r")).await);
    store["agreed"] = direct["agreed"].clone();
    let installed = host.op(store).await;
    assert_eq!(installed["ok"], true, "{installed}");
    // A repair is compared too; made stable since is no change.
    let mut repair = direct.clone();
    repair["repair"] = json!(true);
    repair["agreed"]["prerelease"] = json!(true);
    let repaired = host.op(repair.clone()).await;
    assert_eq!(repaired["ok"], true, "{repaired}");
    repair["agreed"]["file"]["sha256"] = json!("0".repeat(64));
    assert_eq!(code(&host.op(repair).await), "release-changed");
    host.shutdown().await.unwrap();
}

/// A build from source does not become the install of a release of the same commit, nor the
/// other way round.
#[tokio::test(flavor = "multi_thread")]
async fn the_method_that_was_shown_is_the_one_used() {
    let mut host = store_host("newemu").await;
    let gh = host.f.base.join("fx-newemu/gh");
    default_branch(&gh, "r");
    let list = gh.join("api/repos/o/r/releases?per_page=100/_");
    let latest = gh.join("api/repos/o/r/releases/latest/_");
    let manifest = gh.join(format!("raw/o/r/{SHA}/myextension.toml/_"));
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str(
        "[install.source]\ndepends = [\"no-such-tool-mygs\"]\nbuild = [[\"true\"]]\nstage = [[\"true\"]]\n",
    );
    fs::write(&manifest, text).unwrap();
    let released = (fs::read(&latest).unwrap(), fs::read(&list).unwrap());
    let url = "https://github.com/o/r";
    let release = host.op(inspect(url)).await;
    assert_eq!(release["summary"]["method"]["kind"], "release", "{release}");
    fs::remove_file(&latest).unwrap();
    fs::write(&list, "[]").unwrap();
    let built = host.op(inspect(url)).await;
    let summary = &built["summary"];
    assert_eq!(summary["method"]["kind"], "source", "{built}");
    assert_eq!(
        (&summary["tag"], &summary["commit"]),
        (&json!(null), &json!(SHA))
    );

    // The release is gone, so this would be a build.
    let request = install_of(&release);
    assert_eq!(code(&host.op(request.clone()).await), "release-changed");
    // Unchanged: the build starts, and stops at the tool that is missing.
    let reply = host.op(install_of(&built)).await;
    let error = reply["error"].as_str().unwrap_or_default();
    assert!(error.contains("missing tools"), "{reply}");
    fs::write(&latest, &released.0).unwrap();
    fs::write(&list, &released.1).unwrap();
    assert_eq!(code(&host.op(install_of(&built)).await), "release-changed");
    assert!(!host.f.inputs.extensions.join("newemu/.current").exists());
    let installed = host.op(request).await;
    assert_eq!(installed["ok"], true, "{installed}");
    host.shutdown().await.unwrap();
}

/// A recomp's repository that gets a `myextension.toml` is an extension, and the other way round.
#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_does_not_become_an_extension_unseen() {
    let f = fixture();
    let location = recomp_location(&f);
    let gh = publish(&f.base, 'a', "1.0.0", false, &launcher(&[]));
    let config = fixture_installer_config(gh.clone());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let recomp = host.op(inspect(URL)).await;
    assert_eq!(recomp["summary"]["method"]["kind"], "recomp", "{recomp}");
    let manifest = format!("raw/o/Sample_Recomp/{}/myextension.toml/_", "a".repeat(40));
    let text = test_manifest("sample-recomp", "1.0.0").replace(
        "sample-recomp-{version}-{arch}.tar.zst",
        "example-{version}-linux-x64-recomplauncher.zip",
    );
    put(&gh, &manifest, text.as_bytes());
    let native = host.op(inspect(URL)).await;
    assert_eq!(native["summary"]["method"]["kind"], "release", "{native}");
    assert_eq!(code(&host.op(install_of(&recomp)).await), "release-changed");
    fs::remove_file(gh.join(&manifest)).unwrap();
    assert_eq!(code(&host.op(install_of(&native)).await), "release-changed");
    assert!(!location.join("Recomps/sample-recomp").exists());
    assert_eq!(host.op(install_of(&recomp)).await["ok"], true);
    host.shutdown().await.unwrap();
}

/// The same for a recomp, whose file is compared as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_recomp_that_changed_since_the_confirmation_is_refused() {
    let f = fixture();
    let location = recomp_location(&f);
    let base = f.base.clone();
    let gh = publish(&base, 'a', "1.0.0", false, &launcher(&[]));
    let config = fixture_installer_config(gh.clone());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let install = install_of(&host.op(inspect(URL)).await);
    only_tests(&gh, "Sample_Recomp");
    assert_eq!(code(&host.op(install.clone()).await), "release-changed");
    publish(&base, 'a', "1.0.1", false, &launcher(&[]));
    assert_eq!(code(&host.op(install.clone()).await), "release-changed");
    publish(&base, 'b', "1.0.0", false, &launcher(&[]));
    assert_eq!(code(&host.op(install.clone()).await), "release-changed");
    assert!(!location.join("Recomps/sample-recomp").exists());
    // The other way round is no other release: shown as a test release, stable now.
    publish(&base, 'a', "1.0.0", true, &launcher(&[]));
    only_tests(&gh, "Sample_Recomp");
    let list = gh.join("api/repos/o/Sample_Recomp/releases?per_page=100/_");
    let all: Vec<Value> = serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
    fs::write(
        &list,
        json!([all.iter().find(|r| r["tag_name"] == "1.0.0")]).to_string(),
    )
    .unwrap();
    let install = install_of(&host.op(inspect(URL)).await);
    assert_eq!(install["agreed"]["prerelease"], true, "{install}");
    publish(&base, 'a', "1.0.0", false, &launcher(&[]));
    let installed = host.op(install).await;
    assert_eq!(installed["ok"], true, "{installed}");
    host.shutdown().await.unwrap();
}

/// What the installed extension is offered now: a tag, or null.
async fn offered(host: &Host) -> Value {
    let update = check(host).await;
    match update["available"] == true {
        true => update["tag"].clone(),
        false => Value::Null,
    }
}

/// The date of the installed build counts, not that of what its tag holds now.
#[tokio::test(flavor = "multi_thread")]
async fn a_nightly_made_again_does_not_hide_a_numbered_release() {
    let f = fixture();
    recomp_location(&f);
    let base = f.base.clone();
    let gh = publish(&base, 'a', "nightly", true, &launcher(&[]));
    let config = fixture_installer_config(gh.clone());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (_, installed) = inspect_and_install(&host, URL).await;
    assert_eq!(installed["version"], "nightly", "{installed}");
    publish(&base, 'b', "0.4.0-beta.1", true, &launcher(&[]));
    // Made again after the numbered one, as every night.
    publish(&base, 'c', "nightly", true, &launcher(&[]));
    assert_eq!(offered(&host).await, "0.4.0-beta.1");
    host.shutdown().await.unwrap();
}

/// A nightly newer than the last list is not offered the older one of that list.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_nightly_is_not_offered_an_older_one() {
    let f = fixture();
    recomp_location(&f);
    let base = f.base.clone();
    let gh = publish(&base, 'a', "nightly-1", true, &launcher(&[]));
    let config = fixture_installer_config(gh.clone());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (_, installed) = inspect_and_install(&host, URL).await;
    assert_eq!(installed["ok"], true, "{installed}");
    publish(&base, 'b', "nightly-2", true, &launcher(&[]));
    assert_eq!(offered(&host).await, "nightly-2");
    publish(&base, 'c', "nightly-3", true, &launcher(&[]));
    let (_, installed) = inspect_and_install(&host, URL).await;
    assert_eq!(installed["version"], "nightly-3", "{installed}");
    let entry = listed(&host).await;
    assert_ne!(entry["update"]["available"], true, "{entry}");
    assert!(notices(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// A numbered test release from before the project had `recomplauncher.json` blocks neither the
/// first install nor the updates.
#[tokio::test(flavor = "multi_thread")]
async fn a_test_release_that_cannot_be_read_blocks_no_other() {
    let f = fixture();
    recomp_location(&f);
    let base = f.base.clone();
    let bare = |sha: char, tag: &str| {
        let gh = publish(&base, sha, tag, true, &launcher(&[]));
        for at in [sha.to_string().repeat(40), tag.to_owned()] {
            fs::remove_dir_all(gh.join(format!("raw/o/Sample_Recomp/{at}"))).unwrap();
        }
        gh
    };
    let gh = bare('a', "0.3.0-beta.1");
    publish(&base, 'b', "nightly-1", true, &launcher(&[]));
    let config = fixture_installer_config(gh.clone());
    let mut host = sockets_up(start_full(f, false, None, None, timing(), config)).await;
    let (_, installed) = inspect_and_install(&host, URL).await;
    assert_eq!(installed["version"], "nightly-1", "{installed}");
    bare('c', "0.4.0-beta.1");
    assert_eq!(offered(&host).await, Value::Null);
    publish(&base, 'd', "nightly-2", true, &launcher(&[]));
    assert_eq!(offered(&host).await, "nightly-2");
    host.shutdown().await.unwrap();
}
