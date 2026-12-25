//! Projects without a stable release: which pre-release is used, its mark and its updates.
use super::*;
use mygs_extension::channels::{Release, ReleaseList};
use mygs_extension::install::{NoPackage, UpdateInfo};
use mygs_extension::manifest::Manifest;
use serde_json::{Value, json};

const URL: &str = "https://github.com/o/r";
const LIST: &str = "api/repos/o/r/releases?per_page=100";

fn unserve(gh: &Path, rel: &str) {
    fs::remove_file(gh.join(rel).join("_")).unwrap();
}

/// The package of `testemu` 'version', published as a pre-release only.
fn test_release(dir: &Path, version: &str) -> Installer<DirFetch> {
    let i = github(dir, version, Path::new(ADAPTER), |_| {});
    let gh = &i.fetch.0;
    let tag = format!("api/repos/o/r/releases/tags/v{version}");
    let mut release: Value =
        serde_json::from_slice(&fs::read(gh.join(&tag).join("_")).unwrap()).unwrap();
    release["prerelease"] = json!(true);
    let file = manifest(version, RELEASE);
    serve(
        gh,
        &format!("raw/o/r/v{version}/myextension.toml"),
        file.as_bytes(),
    );
    serve(gh, &tag, release.to_string().as_bytes());
    unserve(gh, "api/repos/o/r/releases/latest");
    release["published_at"] = json!("2026-11-05T00:00:00Z");
    serve(gh, LIST, json!([release]).to_string().as_bytes());
    write_adapter_version(&i, version);
    i
}

/// Add releases without files to the list: the edited fields of each.
fn add_to_list(gh: &Path, entries: &[Value]) {
    let mut list: Vec<Value> =
        serde_json::from_slice(&fs::read(gh.join(LIST).join("_")).unwrap()).unwrap();
    list.extend(entries.iter().cloned());
    serve(gh, LIST, json!(list).to_string().as_bytes());
}

fn entry(tag: &str, at: &str, prerelease: bool) -> Value {
    json!({"tag_name": tag, "published_at": at, "prerelease": prerelease, "assets": []})
}

/// Check now: whether an update is offered, its version and its mark.
fn check(i: &Installer<DirFetch>) -> (bool, Option<String>, bool) {
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(i.offer_from_cache("testemu").unwrap().unwrap(), info);
    (info.available, info.version, info.prerelease)
}

fn offered(version: &str, prerelease: bool) -> (bool, Option<String>, bool) {
    (true, Some(version.into()), prerelease)
}

#[test]
fn a_project_with_only_test_releases_installs_its_newest_one_marked() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.10");
    // An older version published again later, and a draft, are not the newest.
    let mut draft = entry("v2.0.0", "2026-12-01T00:00:00Z", true);
    draft["draft"] = json!(true);
    let again = entry("v1.0.0-beta.2", "2026-12-01T00:00:00Z", true);
    add_to_list(&i.fetch.0, &[draft, again]);
    let s = i.prepare(URL).unwrap();
    assert!(s.prerelease);
    assert_eq!(s.manifest.version, "1.0.0-beta.10");
    assert_eq!(
        (s.repo.tag.as_deref(), s.commit.as_str()),
        (Some("v1.0.0-beta.10"), SHA)
    );
    i.install(&s).unwrap();
    assert!(i.source("testemu").unwrap().prerelease);
    assert!(i.prerelease("testemu"));
}

#[test]
fn a_project_that_commits_the_base_version_installs_its_test_package() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    let raw = format!("raw/o/r/{SHA}/myextension.toml");
    serve(&i.fetch.0, &raw, manifest("1.0.0", RELEASE).as_bytes());
    let s = i.prepare(URL).unwrap();
    assert_eq!(
        (s.manifest.version.as_str(), s.prerelease),
        ("1.0.0-beta.1", true)
    );
}

#[test]
fn a_stable_release_always_wins() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let gh = i.fetch.0.clone();
    // The list is not even read: it is broken here.
    serve(&gh, LIST, b"not json");
    let s = i.prepare(URL).unwrap();
    assert_eq!(
        (s.manifest.version.as_str(), s.prerelease),
        ("1.0.0", false)
    );

    // The latest lookup finds none, but the list holds one after all.
    let latest = fs::read(gh.join("api/repos/o/r/releases/latest/_")).unwrap();
    let mut stable: Value = serde_json::from_slice(&latest).unwrap();
    stable["published_at"] = json!("2026-11-01T00:00:00Z");
    unserve(&gh, "api/repos/o/r/releases/latest");
    let newer = entry("v2.0.0-beta.1", "2026-12-01T00:00:00Z", true);
    serve(&gh, LIST, json!([newer, stable]).to_string().as_bytes());
    let s = i.prepare(URL).unwrap();
    assert_eq!(
        (s.manifest.version.as_str(), s.prerelease),
        ("1.0.0", false)
    );

    // One that cannot be installed is refused: no test release instead.
    let bare = json!({"tag_name": "v1.0.0", "assets": []});
    serve(
        &gh,
        "api/repos/o/r/releases/latest",
        bare.to_string().as_bytes(),
    );
    let e = i.prepare(URL).unwrap_err();
    assert!(e.downcast_ref::<NoPackage>().unwrap().released, "{e:#}");
}

#[test]
fn a_stable_release_with_a_tag_mygs_cannot_use_still_counts() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    add_to_list(
        &i.fetch.0,
        &[
            entry("release/1.0", "2026-12-01T00:00:00Z", false),
            entry("v1.0.0-beta.2", "2026-12-01T00:00:00Z", true),
        ],
    );
    // As before: the default branch, whose manifest has no source build.
    let e = i.prepare(URL).unwrap_err();
    assert!(!e.downcast_ref::<NoPackage>().unwrap().released, "{e:#}");
    assert_eq!(check(&i), (false, None, false));
}

#[test]
fn a_test_release_without_a_package_is_passed_over() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    let gh = i.fetch.0.clone();
    let bare = entry("v1.0.0-beta.2", "2026-12-01T00:00:00Z", true);
    add_to_list(&gh, std::slice::from_ref(&bare));
    channels_at(&gh, "v1.0.0-beta.2", "");
    let s = i.prepare(URL).unwrap();
    assert_eq!(s.tag.as_deref(), Some("v1.0.0-beta.1"));
    // Without any package the refusal is that of the first in order.
    serve(&gh, LIST, json!([bare]).to_string().as_bytes());
    let commit = format!("{{\"sha\":\"{SHA}\"}}");
    serve(
        &gh,
        "api/repos/o/r/commits/v1.0.0-beta.2",
        commit.as_bytes(),
    );
    let e = i.prepare(URL).unwrap_err();
    assert!(e.downcast_ref::<NoPackage>().unwrap().released, "{e:#}");
}

#[test]
fn a_failed_list_read_is_an_error_and_an_empty_list_is_not() {
    let t = tempfile::tempdir().unwrap();
    let (i, gh, _) = source_fixture(t.path(), SOURCE, "2.0.0");
    serve(&gh, LIST, b"[]");
    let s = i.prepare(URL).unwrap();
    assert!(matches!(s.method, Method::Source { .. }) && !s.prerelease);
    assert_eq!(s.repo.tag, None);
    unserve(&gh, LIST);
    fs::create_dir(gh.join(LIST).join("_")).unwrap();
    let e = i.prepare(URL).unwrap_err();
    assert!(format!("{e:#}").contains("release lookup failed"), "{e:#}");
}

#[test]
fn a_source_build_at_a_test_release_is_marked() {
    let t = tempfile::tempdir().unwrap();
    let (i, gh, sha) = source_fixture(t.path(), SOURCE, "2.0.0");
    let commit = format!("{{\"sha\":\"{sha}\"}}");
    serve(&gh, "api/repos/o/r/commits/v2.0.0", commit.as_bytes());
    let only = json!([entry("v2.0.0", "2026-11-01T00:00:00Z", true)]);
    serve(&gh, LIST, only.to_string().as_bytes());
    write_adapter_version(&i, "2.0.0");
    let s = i.prepare(URL).unwrap();
    assert!(matches!(s.method, Method::Source { .. }) && s.prerelease);
    i.install(&s).unwrap();
    assert!(i.source("testemu").unwrap().prerelease);
}

/// The mark is the forge's flag, never a word in the tag.
#[test]
fn a_named_tag_has_the_mark_of_its_release() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0");
    assert!(i.prepare_tag(URL, "v1.0.0").unwrap().prerelease);
    for version in ["1.1.0-beta.1", "1.1.0-rc.1", "1.1.0-testing.1"] {
        let i = github(t.path(), version, Path::new(ADAPTER), |_| {});
        assert!(
            !i.prepare_tag(URL, &format!("v{version}"))
                .unwrap()
                .prerelease
        );
        let s = i.prepare(URL).unwrap();
        assert_eq!(
            (s.manifest.version.as_str(), s.prerelease),
            (version, false)
        );
        // A tag without a release, and a folder on this machine, have none.
        unserve(
            &i.fetch.0,
            &format!("api/repos/o/r/releases/tags/v{version}"),
        );
        let e = i.prepare_tag(URL, &format!("v{version}")).unwrap_err();
        assert!(!e.downcast_ref::<NoPackage>().unwrap().released);
        let tree = t.path().join(format!("tree-{version}"));
        assert!(!i.prepare_local(&tree).unwrap().prerelease);
    }
}

#[test]
fn gitea_marks_test_releases_and_gitlab_does_not() {
    let t = tempfile::tempdir().unwrap();
    let mut fetch = gitea_fetch(t.path(), "1.0.0", Default::default());
    let base = "https://codeberg.org/api/v1/repos/o/r/releases";
    let list = format!("{base}?limit=50");
    let mut releases: Value = serde_json::from_slice(&fetch.files[&list]).unwrap();
    releases[0]["prerelease"] = json!(true);
    fetch.put(&list, releases.to_string());
    fetch.files.remove(&format!("{base}/latest"));
    fetch.put("https://codeberg.org/api/v1/version", "{}");
    let i = Installer::new(t.path().join("gitea"), fetch);
    let s = i.prepare("https://codeberg.org/o/r").unwrap();
    assert_eq!((s.manifest.version.as_str(), s.prerelease), ("1.0.0", true));

    let api = "https://gitlab.com/api/v4/projects/o%2Fr";
    let upcoming = json!({"tag_name": "v1.0.0", "upcoming_release": true,
        "released_at": "2027-01-01T00:00:00Z", "assets": {"links": []}});
    let mut fetch = MemFetch::new(Default::default());
    fetch.put(
        &format!("{api}/releases?per_page=50"),
        json!([upcoming]).to_string(),
    );
    fetch.put(&format!("{api}/releases/v1.0.0"), upcoming.to_string());
    fetch.put(api, r#"{"default_branch":"main"}"#);
    let tagged = "f".repeat(40);
    for (reference, commit) in [("main", SHA), ("v1.0.0", tagged.as_str())] {
        let url = format!("{api}/repository/commits/{reference}");
        fetch.put(&url, format!(r#"{{"id":"{commit}"}}"#));
        let file = format!("{api}/repository/files/myextension.toml/raw?ref={commit}");
        fetch.put(&file, manifest("1.0.0", SOURCE));
    }
    let i = Installer::new(t.path().join("gitlab"), fetch);
    let s = i.prepare("https://gitlab.com/o/r").unwrap();
    assert_eq!((s.repo.tag.as_deref(), s.prerelease), (None, false));
    assert_eq!(s.commit, SHA, "the default branch, as before");
    let named = i.prepare_tag("https://gitlab.com/o/r", "v1.0.0").unwrap();
    assert!(!named.prerelease);
    let list = i.read_releases_for(&s.repo, &s.manifest, None).unwrap();
    assert!(list.tests.is_empty());
    assert_eq!(list.prerelease(Some("v1.0.0"), "1.0.0"), Some(false));
}

#[test]
fn the_mark_is_kept_with_each_version_and_left_out_when_false() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    let stable = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&stable, "1.0.0");
    stable.install(&stable.prepare(URL).unwrap()).unwrap();
    assert!(!i.prerelease("testemu"));
    let record = |v: &str| i.root.join(format!("testemu/{v}/.source.json"));
    let text = fs::read_to_string(record("1.0.0")).unwrap();
    assert!(!text.contains("prerelease"), "{text}");

    write_adapter_version(&i, "1.0.0-beta.1");
    i.rollback("testemu").unwrap();
    assert!(i.prerelease("testemu"));
    // Without a record of the version to go back to, the mark of the current one is not its own.
    fs::remove_file(record("1.0.0")).unwrap();
    i.rollback("testemu").unwrap();
    assert!(!i.prerelease("testemu"));
}

#[test]
fn a_test_release_is_offered_the_newer_ones_until_there_is_a_stable_release() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.2");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    let gh = i.fetch.0.clone();
    let mine = ("v1.0.0-beta.2", "2026-11-05T00:00:00Z", true);
    release_list(&gh, &[mine]);
    assert_eq!(check(&i), (false, Some("1.0.0-beta.2".into()), true));
    // Published again later, but older.
    let old = ("v1.0.0-beta.1", "2026-12-09T00:00:00Z", true);
    release_list(&gh, &[old, mine]);
    assert_eq!(check(&i), (false, Some("1.0.0-beta.2".into()), true));
    // Newer by version, not by date.
    let new = ("v1.0.0-beta.10", "2026-11-04T00:00:00Z", true);
    release_list(&gh, &[old, mine, new]);
    assert_eq!(check(&i), offered("1.0.0-beta.10", true));
    // Never one that is not numbered.
    let nightly = ("nightly", "2026-12-10T00:00:00Z", true);
    release_list(&gh, &[nightly, old, mine]);
    assert_eq!(check(&i), (false, Some("1.0.0-beta.2".into()), true));

    // Skipped, and refused, as other updates.
    release_list(&gh, &[mine, new]);
    i.skip_update("testemu", "1.0.0-beta.10").unwrap();
    assert!(!check(&i).0);
    let next = ("v1.0.0-beta.11", "2026-11-06T00:00:00Z", true);
    release_list(&gh, &[next, mine, new]);
    assert_eq!(check(&i), offered("1.0.0-beta.11", true));
    i.refuse_release("testemu", "v1.0.0-beta.11").unwrap();
    assert!(!check(&i).0);

    // Any stable release ends it, also one without a package.
    release_list(
        &gh,
        &[("v1.0.0-beta.12", "2026-11-07T00:00:00Z", true), mine],
    );
    assert!(check(&i).0);
    add_to_list(&gh, &[entry("v0.9.0", "2026-11-01T00:00:00Z", false)]);
    assert_eq!(check(&i), (false, None, false));
}

#[test]
fn a_test_release_this_host_cannot_run_is_not_offered() {
    // Also when the next one in order cannot run either. Each list has its own install, since a
    // refusal is remembered.
    for versions in [&["1.0.0-beta.2"][..], &["1.0.0-beta.2", "1.0.0-beta.3"][..]] {
        let t = tempfile::tempdir().unwrap();
        let i = test_release(t.path(), "1.0.0-beta.1");
        i.install(&i.prepare(URL).unwrap()).unwrap();
        let tags: Vec<String> = versions.iter().map(|v| format!("v{v}")).collect();
        let mut list = vec![("v1.0.0-beta.1", "2026-11-05T00:00:00Z", true)];
        for (version, tag) in versions.iter().zip(&tags) {
            let old = manifest_p1(version, RELEASE);
            let at = format!("raw/o/r/{tag}/myextension.toml");
            serve(&i.fetch.0, &at, old.as_bytes());
            list.push((tag, "2026-11-04T00:00:00Z", true));
        }
        release_list(&i.fetch.0, &list);
        assert!(!check(&i).0, "{versions:?}");
    }
}

#[test]
fn the_first_stable_release_follows_a_test_release_whatever_the_versions_say() {
    for (stable, at) in [
        ("0.1.0", "2026-11-09T00:00:00Z"),
        ("0.1.0", "2026-11-05T00:00:00Z"),
        // The test release was published again after it.
        ("2.0.0", "2026-11-01T00:00:00Z"),
    ] {
        let t = tempfile::tempdir().unwrap();
        let i = test_release(t.path(), "1.0.0-beta.1");
        i.install(&i.prepare(URL).unwrap()).unwrap();
        let tag = format!("v{stable}");
        release_list(
            &i.fetch.0,
            &[
                ("v1.0.0-beta.2", "2026-12-01T00:00:00Z", true),
                ("v1.0.0-beta.1", "2026-11-05T00:00:00Z", true),
                (&tag, at, false),
            ],
        );
        assert_eq!(check(&i), offered(stable, false), "{stable} {at}");
        assert!(i.prerelease("testemu"));
        let next = github(t.path(), stable, Path::new(ADAPTER), |_| {});
        write_adapter_version(&next, stable);
        next.install(&next.prepare_release(URL, &tag).unwrap())
            .unwrap();
        assert!(!next.prerelease("testemu"));
        assert!(!check(&next).0);
    }
}

#[test]
fn a_stable_release_on_a_later_page_counts() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    let tags: Vec<String> = (1..=30).map(|n| format!("v1.0.0-beta.{n}")).collect();
    let many: Vec<_> = tags
        .iter()
        .map(|t| (t.as_str(), "2026-11-05T00:00:00Z", true))
        .collect();
    release_list(&i.fetch.0, &many);
    assert_eq!(check(&i), offered("1.0.0-beta.30", true));
    let mut stable = entry("v0.9.0", "2026-11-01T00:00:00Z", false);
    let latest = "api/repos/o/r/releases/latest";
    serve(&i.fetch.0, latest, stable.to_string().as_bytes());
    assert_eq!(check(&i), (false, None, false));
    let name = format!("testemu-2.0.0-{}.tar.zst", std::env::consts::ARCH);
    stable = entry("v2.0.0", "2026-11-06T00:00:00Z", false);
    stable["assets"] = json!([{"name": name}, {"name": format!("{name}.sha256")}]);
    serve(&i.fetch.0, latest, stable.to_string().as_bytes());
    assert_eq!(check(&i), offered("2.0.0", false));
    // One whose tag MyGS cannot use ends the offers, and is no error.
    let unusable = entry("release/3.0", "2026-11-07T00:00:00Z", false);
    serve(&i.fetch.0, latest, unusable.to_string().as_bytes());
    assert_eq!(check(&i), (false, None, false));
}

/// A server's page holds only nightlies; its latest release is far down the list.
#[test]
fn a_gitea_page_of_nightlies_does_not_hide_the_stable_release() {
    let t = tempfile::tempdir().unwrap();
    let text = include_str!("../fixtures/release-lists/gitea-nightlies.json");
    let base = "https://codeberg.org/api/v1/repos/o/r/releases";
    let mut fetch = MemFetch::new(Default::default());
    fetch.put(&format!("{base}?limit=50"), text);
    let mut i = Installer::new(t.path().join("ext"), fetch);
    i.arch = "x86_64".into();
    let mut repo = parse_repo_url("https://codeberg.org/o/r").unwrap();
    repo.forge = Some(Forge::Gitea);
    let m = Manifest::parse(&manifest("1.0.0", RELEASE)).unwrap();
    assert_eq!(
        i.read_releases_for(&repo, &m, None).unwrap().tests.len(),
        30
    );
    for tag in ["v4.2.0", "release/4.2"] {
        let latest = entry(tag, "2026-12-01T00:00:00Z", false);
        i.fetch.put(&format!("{base}/latest"), latest.to_string());
        let list = i.read_releases_for(&repo, &m, None).unwrap();
        assert!(list.tests.is_empty(), "{tag}");
    }
}

fn dated(tag: &str, at: &str, channel: &str) -> Release {
    Release {
        tag: tag.into(),
        version: tag.trim_start_matches('v').into(),
        channel: channel.into(),
        published_at: at.into(),
        prerelease: true,
        installable: true,
        notes_url: String::new(),
    }
}

/// From every installed release, in any order of the list, updates end at one release and never
/// come back to one they left.
#[test]
fn every_chain_of_updates_ends_and_the_order_of_the_list_does_not_matter() {
    let real = [
        include_str!("../fixtures/release-lists/numbered-and-nightly.json"),
        include_str!("../fixtures/release-lists/gitea-nightlies.json"),
        include_str!("../fixtures/release-lists/stable-and-nightly.json"),
    ];
    for text in real {
        let releases: Vec<Value> = serde_json::from_str(text).unwrap();
        // The same numbers published again, an equal version and equal dates too.
        let mut releases: Vec<(String, String)> = releases
            .iter()
            .map(|r| {
                (
                    r["tag_name"].as_str().unwrap(),
                    r["published_at"].as_str().unwrap(),
                )
            })
            .map(|(tag, at)| (tag.to_owned(), at.to_owned()))
            .collect();
        for (tag, at) in [
            ("0.7.2.0-beta.1", "2027-01-01"),
            ("v0.1.0-a", "2027-01-02"),
            ("moving", "2027-01-02"),
            ("other", "2027-01-02"),
        ] {
            releases.push((tag.into(), at.into()));
        }
        let mut ends = std::collections::BTreeMap::new();
        for seed in 0..40 {
            let order: Vec<Value> = releases.iter().map(|r| json!(r)).collect();
            let order = super::test_release_rule::shuffled(&order, seed);
            let list = ReleaseList {
                tests: order
                    .iter()
                    .map(|r| dated(r[0].as_str().unwrap(), r[1].as_str().unwrap(), ""))
                    .collect(),
                ..Default::default()
            };
            for (tag, at) in &releases {
                let mut chain = vec![tag.clone()];
                let mut now = (tag.as_str(), at.as_str());
                while let Some((next, true)) = list.next_test(now.0, Some(now.1)) {
                    assert!(!chain.contains(&next.tag), "{chain:?} -> {}", next.tag);
                    chain.push(next.tag.clone());
                    now = (&next.tag, &next.published_at);
                }
                let known = ends.entry(tag.clone()).or_insert_with(|| chain.clone());
                assert_eq!(*known, chain);
            }
        }
    }
}

#[test]
fn a_release_no_channel_takes_can_be_chosen_and_the_offered_one_is_always_listed() {
    let day = |n: usize| format!("2026-12-{n:02}T00:00:00Z");
    let mut list = ReleaseList {
        releases: (2..=31)
            .map(|n| dated(&format!("b{n}"), &day(n), "beta"))
            .collect(),
        ..Default::default()
    };
    list.tests = list.releases.clone();
    list.tests.push(dated("v1.0", &day(1), ""));
    assert_eq!(list.choices(None).len(), 30);
    let choices = list.choices(Some("v1.0"));
    assert_eq!((choices.len(), &choices[0]["tag"]), (30, &json!("b31")));
    assert_eq!(
        choices[29],
        json!({"tag": "v1.0", "version": "1.0", "channel": null, "published_at": day(1),
            "prerelease": true, "installable": true, "notes_url": ""})
    );
    // The newest that each channel names too, also the highest numbered one behind 30 nightlies.
    let named = [
        dated("stable", &day(0), "stable"),
        dated("v0.1-beta", "2026-11-01", "beta"),
    ];
    list.channels = named
        .iter()
        .map(|r| {
            serde_json::from_value(json!({"id": r.channel, "name": r.channel, "newest": r}))
                .unwrap()
        })
        .collect();
    list.releases.extend(named);
    let choices = list.choices(Some("v1.0"));
    let tags: Vec<_> = choices.iter().map(|c| c["tag"].as_str().unwrap()).collect();
    assert_eq!((tags.len(), tags[0]), (30, "b31"));
    assert_eq!(tags[27..], ["v1.0", "stable", "v0.1-beta"]);
}

#[test]
fn a_summary_names_the_tag_of_its_release_without_pinning_the_install() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    let s = i.prepare(URL).unwrap();
    assert_eq!((s.tag.as_deref(), &s.repo.tag), (Some("v1.0.0"), &None));
    i.install(&s).unwrap();
    assert_eq!(i.source("testemu").unwrap().tag, None);
    let test = tempfile::tempdir().unwrap();
    let i = test_release(test.path(), "1.0.0-beta.1");
    assert_eq!(
        i.prepare(URL).unwrap().tag.as_deref(),
        Some("v1.0.0-beta.1")
    );
    // Without test releases: the default branch, as before.
    let e = i.prepare_stable(URL).unwrap_err();
    assert!(!e.downcast_ref::<NoPackage>().unwrap().released, "{e:#}");
    let source = tempfile::tempdir().unwrap();
    let (i, _, _) = source_fixture(source.path(), SOURCE, "2.0.0");
    assert_eq!(i.prepare(URL).unwrap().tag, None);
}

#[test]
fn a_release_made_stable_later_loses_its_mark() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    release_list(&i.fetch.0, &[("v1.0.0", "2026-11-05T00:00:00Z", false)]);
    assert!(!check(&i).0);
    assert!(!i.prerelease("testemu"));
    // And the other way round, also for an install from before the mark was recorded.
    let stable = tempfile::tempdir().unwrap();
    let i = github(stable.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    release_list(&i.fetch.0, &[("v1.0.0", "2026-11-05T00:00:00Z", true)]);
    check(&i);
    assert!(i.prerelease("testemu"));
}

#[test]
fn an_installed_stable_release_is_not_offered_a_test_release() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    let newer = ("v1.1.0-beta.1", "2026-12-01T00:00:00Z", true);
    release_list(
        &i.fetch.0,
        &[newer, ("v1.0.0", "2026-11-01T00:00:00Z", false)],
    );
    assert_eq!(check(&i), (false, Some("1.0.0".into()), false));
    // Not even when the project withdrew every stable release.
    unserve(&i.fetch.0, "api/repos/o/r/releases/latest");
    release_list(&i.fetch.0, &[newer]);
    assert_eq!(check(&i), (false, None, false));
}

#[test]
fn declared_channels_keep_their_rules_and_the_choice() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    let gh = i.fetch.0.clone();
    let mine = ("v1.0.0-beta.1", "2026-11-05T00:00:00Z", true);
    // The list is newest by date: a later one published for an older version.
    let later = ("v0.9.0-beta.1", "2026-11-06T00:00:00Z", true);
    release_list(&gh, &[later, mine]);
    // The channels are those of the release an install would take.
    channels_at(&gh, "v1.0.0-beta.1", TESTING_CHANNELS);
    assert_eq!(check(&i), (false, Some("1.0.0-beta.1".into()), true));
    assert_eq!(
        (i.stored_channel("testemu"), i.channel("testemu")),
        (None, "stable".into())
    );
    // The Testing channel the owner chose goes by date, as before, and is marked.
    i.set_channel("testemu", "testing").unwrap();
    assert_eq!(check(&i), offered("0.9.0-beta.1", true));
}

#[test]
fn an_offer_from_an_older_host_is_marked() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    let ext = i.root.join("testemu");
    let release = json!({"tag": "v1.1.0-beta.1", "version": "1.1.0-beta.1", "channel": "testing",
        "published_at": "2026-11-06T00:00:00Z", "prerelease": true, "installable": true, "notes_url": ""});
    let list = json!({"channels": [{"id": "testing", "name": "Testing"}], "releases": [release],
        "published": [{"tag": "v1.1.0-beta.1", "version": "1.1.0-beta.1", "published_at": ""}]});
    fs::write(ext.join(".releases.json"), list.to_string()).unwrap();
    let old = json!({"available": true, "version": "1.1.0-beta.1", "tag": "v1.1.0-beta.1", "checked_at": null});
    fs::write(ext.join(".update.json"), old.to_string()).unwrap();
    let info: UpdateInfo = i.update_info("testemu").unwrap();
    assert!(info.available && info.prerelease, "{info:?}");
}

/// Normal case: one request for a check, none for the list before an install.
#[test]
fn a_project_with_a_stable_release_costs_no_extra_request() {
    struct Counting(DirFetch, std::sync::Mutex<Vec<String>>);
    impl Fetch for Counting {
        fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
            self.1.lock().unwrap().push(url.into());
            self.0.bytes(url, limit)
        }
        fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()> {
            self.0.file(url, dest, limit)
        }
    }
    let t = tempfile::tempdir().unwrap();
    let base = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&base, "1.0.0");
    release_list(&base.fetch.0, &[("v1.0.0", "2026-11-01T00:00:00Z", false)]);
    let fetch = Counting(DirFetch(base.fetch.0.clone()), Default::default());
    let mut i = Installer::github(base.root.clone(), fetch);
    (i.api, i.raw) = (base.api.clone(), base.raw.clone());
    i.download_prefix = base.download_prefix.clone();
    let releases = || {
        let mut asked = i.fetch.1.lock().unwrap();
        let found = asked.iter().filter(|u| u.contains("/releases")).cloned();
        let found: Vec<_> = found.collect();
        asked.clear();
        found
    };
    let s = i.prepare(URL).unwrap();
    assert_eq!(releases(), ["fixture://api/repos/o/r/releases/latest"]);
    i.install(&s).unwrap();
    i.check_update("testemu").unwrap();
    assert_eq!(
        releases(),
        ["fixture://api/repos/o/r/releases?per_page=100"]
    );
    // Only test releases: whether a stable one is further down the list.
    release_list(&base.fetch.0, &[("v1.0.0", "2026-11-01T00:00:00Z", true)]);
    i.check_update("testemu").unwrap();
    assert_eq!(
        releases(),
        [
            "fixture://api/repos/o/r/releases?per_page=100",
            "fixture://api/repos/o/r/releases/latest"
        ]
    );
}

/// A release whose manifest names another version has no package of its own. It is passed over by
/// that check only: the project can correct it under the same tag.
#[test]
fn a_test_release_that_was_corrected_is_offered_again() {
    let t = tempfile::tempdir().unwrap();
    let i = test_release(t.path(), "1.0.0-beta.1");
    i.install(&i.prepare(URL).unwrap()).unwrap();
    let i = test_release(t.path(), "1.0.0-beta.2");
    let offered = || {
        let info = i.check_offer("testemu").unwrap().unwrap();
        info.tag.filter(|_| info.available)
    };
    let named = |version: &str| {
        for at in [SHA, "v1.0.0-beta.2"] {
            let file = format!("raw/o/r/{at}/myextension.toml");
            serve(&i.fetch.0, &file, manifest(version, RELEASE).as_bytes());
        }
    };
    named("2.0.0");
    assert_eq!(offered(), None);
    named("1.0.0-beta.2");
    assert_eq!(offered().as_deref(), Some("v1.0.0-beta.2"));
}
