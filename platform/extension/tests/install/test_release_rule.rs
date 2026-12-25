//! Which test release is taken and what follows it, on release lists of real projects
//! with other names (`tests/fixtures/release-lists`).
use super::*;
use serde_json::{Value, json};

const REPO: &str = "SampleGameRecomp";
const ID: &str = "samplegamerecomp";
const URL: &str = "https://github.com/o/SampleGameRecomp";
const API: &str = "https://api.github.com/repos/o/SampleGameRecomp";
const RAW: &str = "https://raw.githubusercontent.com/o/SampleGameRecomp";
const NUMBERED_AND_NIGHTLY: &str =
    include_str!("../fixtures/release-lists/numbered-and-nightly.json");
const STABLE_AND_NIGHTLY: &str = include_str!("../fixtures/release-lists/stable-and-nightly.json");
const STABLE_AND_DEPENDENCIES: &str =
    include_str!("../fixtures/release-lists/stable-and-dependencies.json");

fn list(text: &str) -> Vec<Value> {
    serde_json::from_str(text).unwrap()
}

/// The same list in another order, the same one for the same seed.
pub(super) fn shuffled(list: &[Value], seed: u64) -> Vec<Value> {
    let (mut list, mut state) = (list.to_vec(), seed.wrapping_mul(6364136223846793005) | 1);
    for i in (1..list.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        list.swap(i, (state >> 33) as usize % (i + 1));
    }
    list
}

/// The list as it is and turned round. Every check writes to disk, so the many orders are left to
/// the test of whole chains, which does not.
fn both_orders(list: &[Value]) -> [Vec<Value>; 2] {
    [list.to_vec(), list.iter().rev().cloned().collect()]
}

/// A recomp repository with these releases; `latest` is the tag GitHub calls the latest.
fn recomp(root: &Path, releases: &[Value], latest: Option<&str>) -> Installer<MemFetch> {
    let mut fetch = MemFetch::new(Default::default());
    let file = json!({"format": 1, "name": "Sample", "start": {"program": ["Sample"]}});
    for release in releases {
        let tag = release["tag_name"].as_str().unwrap();
        fetch.put(
            &format!("{API}/commits/{tag}"),
            format!(r#"{{"sha":"{SHA}"}}"#),
        );
        fetch.put(
            &format!("{RAW}/{tag}/recomplauncher.json"),
            file.to_string(),
        );
        for asset in release["assets"].as_array().unwrap() {
            let name = asset["name"].as_str().unwrap();
            let sum = match name {
                "SHA256SUMS" => "\n".to_owned(),
                name if name.ends_with(".sha256") => "a".repeat(64),
                _ => continue,
            };
            fetch.put(asset["browser_download_url"].as_str().unwrap(), sum);
        }
        if latest == Some(tag) {
            fetch.put(&format!("{API}/releases/latest"), release.to_string());
        }
    }
    fetch.put(
        &format!("{API}/releases?per_page=100"),
        json!(releases).to_string(),
    );
    fetch.put(
        &format!("{RAW}/{SHA}/recomplauncher.json"),
        file.to_string(),
    );
    let mut i = Installer::new(root.join("extensions"), fetch);
    i.arch = "x86_64".into();
    i
}

/// Write the record of an installed release, without its files.
fn installed(i: &Installer<MemFetch>, tag: &str) {
    let version = tag.trim_start_matches('v');
    let ext = i.root.join(ID);
    let _ = fs::remove_dir_all(&ext);
    let manifest = format!(
        "id = \"{ID}\"\nname = \"Sample\"\nversion = \"{version}\"\nlicense = \"Unknown\"\n\
         protocol = 3\nroles = [\"launcher\"]\nrecomp = true\n\
         [assets]\nicon = \"icon.png\"\nlogo = \"logo.png\"\nbadge = \"badge.svg\"\n\
         [[channels]]\nid = \"stable\"\nname = \"Stable\"\nprerelease = false\ndefault = true\n\
         [[channels]]\nid = \"beta\"\nname = \"Beta\"\nprerelease = true\n"
    );
    put(
        &ext,
        &format!("{version}/myextension.toml"),
        manifest.as_bytes(),
    );
    let source = json!({"url": URL, "owner": "o", "repo": REPO, "forge": "github", "commit": SHA,
        "tag": tag, "method": "recomp", "version": version, "prerelease": true});
    put(
        &ext,
        &format!("{version}/.source.json"),
        source.to_string().as_bytes(),
    );
    put(&ext, ".current", version.as_bytes());
}

/// What an installed `tag` is offered.
fn offer(i: &Installer<MemFetch>, tag: &str) -> Option<String> {
    installed(i, tag);
    let info = i.check_update(ID).unwrap().unwrap();
    info.available.then(|| info.tag.unwrap())
}

fn picked(i: &Installer<MemFetch>) -> String {
    match i.prepare(URL).unwrap().method {
        Method::Recomp { tag, .. } => tag,
        other => panic!("{other:?}"),
    }
}

fn test_only(tag: &str, at: &str) -> Value {
    let name = format!("Sample_Game-{tag}-x86_64.AppImage");
    json!({"tag_name": tag, "prerelease": true, "draft": false, "published_at": at,
        "assets": [{"name": name, "size": 5, "digest": format!("sha256:{}", "a".repeat(64)),
            "browser_download_url": format!("https://files.example.org/{name}")}]})
}

#[test]
fn a_numbered_test_release_is_taken_before_a_later_nightly() {
    let t = tempfile::tempdir().unwrap();
    let real = list(NUMBERED_AND_NIGHTLY);
    for order in both_orders(&real) {
        let i = recomp(t.path(), &order, None);
        assert_eq!(picked(&i), "v0.7.2-beta.1");
        assert_eq!(offer(&i, "v0.7.1-beta.1").as_deref(), Some("v0.7.2-beta.1"));
        assert_eq!(offer(&i, "v0.7.2-beta.1"), None);
        // The nightly was published after every numbered release.
        assert_eq!(offer(&i, "nightly"), None);
    }
}

#[test]
fn only_what_can_be_installed_counts() {
    let t = tempfile::tempdir().unwrap();
    let mut real = list(NUMBERED_AND_NIGHTLY);
    let without = |release: &mut Value| {
        let assets = release["assets"].as_array_mut().unwrap();
        assets.retain(|a| !a["name"].as_str().unwrap().contains("x86_64"));
    };
    without(&mut real[0]);
    assert_eq!(picked(&recomp(t.path(), &real, None)), "v0.7.1-beta.1");
    // Nothing numbered is left: the latest of the others.
    for release in real.iter_mut().filter(|r| r["tag_name"] != "nightly") {
        without(release);
    }
    assert_eq!(picked(&recomp(t.path(), &real, None)), "nightly");
}

#[test]
fn a_project_without_numbered_tags_still_gets_its_latest() {
    let t = tempfile::tempdir().unwrap();
    let old = test_only("game-1.2", "2026-12-01T00:00:00Z");
    let new = test_only("v12", "2026-12-02T00:00:00Z");
    for releases in [[old.clone(), new.clone()], [new, old]] {
        let i = recomp(t.path(), &releases, None);
        assert_eq!(picked(&i), "v12");
        assert_eq!(offer(&i, "game-1.2").as_deref(), Some("v12"));
        assert_eq!(offer(&i, "v12"), None);
    }
}

/// The list of the review: updates went beta.1, beta.2, nightly, beta.1 and so on.
#[test]
fn updates_never_go_in_a_circle() {
    let t = tempfile::tempdir().unwrap();
    let releases = [
        test_only("v1.0.0-beta.1", "2026-12-05T00:00:00Z"),
        test_only("nightly", "2026-12-04T00:00:00Z"),
        test_only("v1.0.0-beta.2", "2026-12-03T00:00:00Z"),
    ];
    let i = recomp(t.path(), &releases, None);
    assert_eq!(picked(&i), "v1.0.0-beta.2");
    // The same for an owner who follows the Beta channel, which is MyGS's own.
    for (tag, next) in [
        ("v1.0.0-beta.1", Some("v1.0.0-beta.2")),
        ("v1.0.0-beta.2", None),
        ("nightly", None),
    ] {
        installed(&i, tag);
        i.set_channel(ID, "beta").unwrap();
        let info = i.check_update(ID).unwrap().unwrap();
        assert_eq!(
            info.tag.filter(|_| info.available).as_deref(),
            next,
            "{tag}"
        );
        let newest = i.channels(ID)[1].newest.clone().unwrap();
        assert_eq!(newest.tag, "v1.0.0-beta.2");
    }
    assert_eq!(offer(&i, "v1.0.0-beta.1").as_deref(), Some("v1.0.0-beta.2"));
    assert_eq!(offer(&i, "v1.0.0-beta.2"), None);
    assert_eq!(offer(&i, "nightly"), None);
}

/// A commit in a tag says nothing about the order, whatever its characters.
#[test]
fn builds_of_one_version_go_by_date() {
    let t = tempfile::tempdir().unwrap();
    for commit in ["abc1234", "1234567", "20261130"] {
        let old = format!("v0.5.0-{commit}");
        let releases = [
            test_only(&old, "2026-12-01T00:00:00Z"),
            test_only("v0.5.0-3f2a9bc", "2026-12-02T00:00:00Z"),
        ];
        for order in both_orders(&releases) {
            let i = recomp(t.path(), &order, None);
            assert_eq!(picked(&i), "v0.5.0-3f2a9bc");
            assert_eq!(offer(&i, &old).as_deref(), Some("v0.5.0-3f2a9bc"));
            assert_eq!(offer(&i, "v0.5.0-3f2a9bc"), None);
        }
    }
    // A word and its number, and a plain small number, still count.
    for (low, high) in [("beta1234567", "beta1234568"), ("1", "2")] {
        let [low, high] = [low, high].map(|id| format!("v0.5.0-{id}"));
        let releases = [
            test_only(&low, "2026-12-02T00:00:00Z"),
            test_only(&high, "2026-12-01T00:00:00Z"),
        ];
        for order in both_orders(&releases) {
            let i = recomp(t.path(), &order, None);
            assert_eq!(picked(&i), high);
            assert_eq!(offer(&i, &low), Some(high.clone()));
        }
    }
}

/// An installed nightly the list does not show has no date: it follows its own kind, never an
/// older numbered release.
#[test]
fn a_nightly_that_is_not_listed_follows_its_own_kind() {
    let t = tempfile::tempdir().unwrap();
    let numbered = test_only("v0.1", "2026-11-01T00:00:00Z");
    let one = test_only("nightly-1", "2026-12-01T00:00:00Z");
    let two = test_only("nightly-2", "2026-12-02T00:00:00Z");
    // Deleted from the list.
    for seed in 0..4 {
        let releases = shuffled(&[numbered.clone(), one.clone(), two.clone()], seed);
        let i = recomp(t.path(), &releases, None);
        assert_eq!(offer(&i, "nightly-0").as_deref(), Some("nightly-2"));
    }
    // Beyond the first page.
    let mut page: Vec<Value> = (1..=99)
        .map(|n| {
            test_only(
                &format!("nightly-{n:03}"),
                &format!("2026-12-01T00:{:02}:{:02}Z", n / 60, n % 60),
            )
        })
        .collect();
    page.push(numbered.clone());
    let i = recomp(t.path(), &page, None);
    assert_eq!(offer(&i, "nightly-000").as_deref(), Some("nightly-099"));
    // Nothing of its kind is left.
    let i = recomp(t.path(), &[numbered], None);
    assert_eq!(offer(&i, "nightly-0").as_deref(), Some("v0.1"));
}

#[test]
fn an_installed_nightly_goes_to_a_later_nightly_or_a_later_numbered_release() {
    let t = tempfile::tempdir().unwrap();
    let one = test_only("nightly-1", "2026-12-01T00:00:00Z");
    let numbered = test_only("v0.1", "2026-12-02T00:00:00Z");
    let two = test_only("nightly-2", "2026-12-03T00:00:00Z");
    let i = recomp(t.path(), &[two.clone(), numbered, one.clone()], None);
    assert_eq!(offer(&i, "nightly-1").as_deref(), Some("v0.1"));
    assert_eq!(offer(&i, "nightly-2"), None);
    assert_eq!(offer(&i, "v0.1"), None);
    let early = test_only("v0.1", "2026-11-01T00:00:00Z");
    let i = recomp(t.path(), &[two, early, one], None);
    assert_eq!(offer(&i, "nightly-1").as_deref(), Some("nightly-2"));
}

/// The same tag with another file shows no update, and never a wrong one.
#[test]
fn a_nightly_whose_file_changed_shows_no_update() {
    let t = tempfile::tempdir().unwrap();
    let mut nightly = test_only("nightly", "2026-12-04T00:00:00Z");
    nightly["assets"][0]["digest"] = json!(format!("sha256:{}", "b".repeat(64)));
    let numbered = test_only("v0.1", "2026-12-02T00:00:00Z");
    let i = recomp(t.path(), &[nightly, numbered], None);
    assert_eq!(offer(&i, "nightly"), None);
}

#[test]
fn a_real_stable_release_wins_over_nightlies_and_dependencies() {
    let t = tempfile::tempdir().unwrap();
    for (text, latest) in [
        (STABLE_AND_NIGHTLY, "v0.9.7"),
        (STABLE_AND_DEPENDENCIES, "v0.2.2"),
    ] {
        for seed in 0..3 {
            let i = recomp(t.path(), &shuffled(&list(text), seed), Some(latest));
            assert_eq!(picked(&i), latest);
        }
    }
}

/// A nightly missing from the list just now keeps the date the last list had.
#[test]
fn an_installed_nightly_keeps_its_last_known_date() {
    let t = tempfile::tempdir().unwrap();
    let numbered = test_only("v0.1", "2026-12-02T00:00:00Z");
    let mine = test_only("nightly-5", "2026-12-01T00:00:00Z");
    let i = recomp(t.path(), &[mine, numbered.clone()], None);
    assert_eq!(offer(&i, "nightly-5").as_deref(), Some("v0.1"));
    let older = test_only("nightly-4", "2026-11-01T00:00:00Z");
    let i = recomp(t.path(), &[older, numbered], None);
    for _ in 0..2 {
        let info = i.check_update(ID).unwrap().unwrap();
        assert_eq!(info.tag.as_deref(), Some("v0.1"));
    }
}

/// A full first page of nightlies is read on for a numbered test release, and only then.
#[test]
fn a_numbered_test_release_is_found_beyond_the_first_page() {
    let t = tempfile::tempdir().unwrap();
    let nightlies = |from: usize| -> Vec<Value> {
        (from..from + 30)
            .map(|n| test_only(&format!("nightly-{n}"), "2026-12-01T00:00:00Z"))
            .collect()
    };
    let numbered = test_only("v0.1", "2026-12-05T00:00:00Z");
    let page = |n: usize| format!("{API}/releases?per_page=100&page={n}");
    let found = |first: Vec<Value>, last: usize| {
        let mut i = recomp(t.path(), &first, None);
        for n in 2..last {
            i.fetch.put(&page(n), json!(nightlies(n * 30)).to_string());
        }
        i.fetch.put(&page(last), json!([numbered]).to_string());
        i.fetch
            .put(&format!("{RAW}/v0.1/recomplauncher.json"), "{}");
        offer(&i, "nightly-0")
    };
    assert_eq!(found(nightlies(0), 2).as_deref(), Some("v0.1"));
    assert_eq!(found(nightlies(0), 5).as_deref(), Some("v0.1"));
    // Not beyond the limit, and not after a page that was not full.
    assert_ne!(found(nightlies(0), 6).as_deref(), Some("v0.1"));
    assert_ne!(
        found(nightlies(0)[..29].to_vec(), 2).as_deref(),
        Some("v0.1")
    );
}

/// The offer names the exact files; one that cannot be read names none, and an old value never
/// stays beside it.
#[test]
fn a_check_reads_what_its_offer_installs() {
    let t = tempfile::tempdir().unwrap();
    let one = test_only("v0.1", "2026-12-01T00:00:00Z");
    let two = test_only("v0.2", "2026-12-02T00:00:00Z");
    let between = test_only("v0.1.5", "2026-12-01T12:00:00Z");
    let releases = [two.clone(), between.clone(), one];
    let tagged = |tag: &str| format!("{API}/releases/tags/{tag}");
    let commit = format!("{API}/commits/v0.2");
    let mut i = recomp(t.path(), &releases, None);
    i.fetch.put(&tagged("v0.2"), two.to_string());
    i.fetch.put(&tagged("v0.1.5"), between.to_string());
    installed(&i, "v0.1");
    let offered = |i: &Installer<MemFetch>| i.check_offer(ID).unwrap().unwrap().agreed;
    let agreed = offered(&i).unwrap();
    assert_eq!(agreed.tag.as_deref(), Some("v0.2"));
    assert_eq!(agreed.commit, SHA);
    // The same list, but the release cannot be read now.
    i.fetch.put(&commit, "{}");
    assert_eq!(offered(&i), None);
    let kept = i.update_record(ID).unwrap();
    assert_eq!((kept.tag.as_deref(), kept.agreed), (Some("v0.2"), None));
    // The tag names a commit without the project's file: the next one, until a later check.
    i.fetch
        .put(&commit, format!(r#"{{"sha":"{}"}}"#, "b".repeat(40)));
    assert_eq!(offered(&i).unwrap().tag.as_deref(), Some("v0.1.5"));
    // Another release is offered from the stored list: what was read is not of that one.
    i.fetch.put(&commit, format!(r#"{{"sha":"{SHA}"}}"#));
    assert_eq!(offered(&i), Some(agreed));
    i.refuse_release(ID, "v0.2").unwrap();
    let other = i.offer_from_cache(ID).unwrap().unwrap();
    assert_eq!(other.tag.as_deref(), Some("v0.1.5"));
    assert_eq!(other.agreed, None);
}

/// A numbered test release from before the project had its file does not hide the later ones,
/// and counts again once it has it.
#[test]
fn a_test_release_without_its_file_is_passed_over() {
    let t = tempfile::tempdir().unwrap();
    let bare = test_only("v0.3", "2026-12-05T00:00:00Z");
    let older = test_only("v0.2", "2026-12-04T00:00:00Z");
    let one = test_only("nightly-1", "2026-12-01T00:00:00Z");
    let two = test_only("nightly-2", "2026-12-02T00:00:00Z");
    for releases in both_orders(&[bare, older, one, two]) {
        let mut i = recomp(t.path(), &releases, None);
        let file = format!("{RAW}/v0.3/recomplauncher.json");
        let text = i.fetch.files.remove(&file).unwrap();
        let other = format!("{RAW}/v0.2/recomplauncher.json");
        i.fetch.files.remove(&other).unwrap();
        assert_eq!(picked(&i), "nightly-2");
        assert_eq!(offer(&i, "nightly-1").as_deref(), Some("nightly-2"));
        i.fetch.files.insert(file, text);
        let info = i.check_update(ID).unwrap().unwrap();
        assert_eq!(info.tag.as_deref(), Some("v0.3"));
    }
}
