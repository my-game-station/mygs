use anyhow::Result;
use mygs_extension::channels::{
    ChannelInfo, ChannelLookup, ChannelRules, GithubAsset, GithubRelease, ReleaseList, classify,
    list_releases, parse_releases, version_from_tag,
};
use mygs_extension::install::{Fetch, NotFound};
use mygs_extension::manifest::{Manifest, Role};
use std::path::Path;

const MANIFEST: &str = r#"
id = "kytyps5"
name = "KytyPS5"
version = "0.7.0"
license = "GPL-2.0"
protocol = 2
roles = ["emulator"]
adapter = "bin/kytyps5-adapter"
[assets]
icon = "assets/icon.png"
logo = "assets/logo.png"
badge = "assets/badge.svg"
[install.release]
asset = "kytyps5-{version}-linux-{arch}.tar.zst"
sha256_asset = "{asset}.sha256"
"#;

/// KytyPS5's `[[channels]]` as its repository declares them.
const KYTYPS5_CHANNELS: &str = r#"
[[channels]]
id = "stable"
name = "Stable"
tag = '^v\d+\.\d+\.\d+$'
prerelease = false
default = true

[[channels]]
id = "testing"
name = "Testing"
tag = '^v\d+\.\d+\.\d+-testing\.\d+$'
prerelease = true
"#;

/// No channels declared: the implicit Stable channel only.
fn manifest() -> Manifest {
    Manifest::parse(MANIFEST).unwrap()
}

fn with_channels(channels: &str) -> Manifest {
    Manifest::parse(&format!("{MANIFEST}{channels}")).unwrap()
}

fn fixture() -> Vec<GithubRelease> {
    parse_releases(include_bytes!("fixtures/kytyps5-releases.json")).unwrap()
}

/// A release with both package files present.
fn rel(tag: &str, published_at: &str, prerelease: bool) -> GithubRelease {
    let name = format!("kytyps5-{}-linux-x86_64.tar.zst", version_from_tag(tag));
    GithubRelease {
        tag: tag.into(),
        prerelease,
        published_at: published_at.into(),
        html_url: format!("https://github.com/o/r/releases/tag/{tag}"),
        assets: vec![
            GithubAsset {
                name: name.clone(),
                digest: None,
            },
            GithubAsset {
                name: format!("{name}.sha256"),
                digest: None,
            },
        ],
    }
}

fn run(
    releases: &[GithubRelease],
    m: &Manifest,
) -> (Vec<ChannelInfo>, Vec<mygs_extension::channels::Release>) {
    classify(releases, &ChannelRules::of(m), m, "x86_64")
}

/// `(channel id, newest tag)` of every channel, in order.
fn newest(channels: &[ChannelInfo]) -> Vec<(&str, Option<&str>)> {
    channels
        .iter()
        .map(|c| (c.id.as_str(), c.newest.as_ref().map(|r| r.tag.as_str())))
        .collect()
}

#[test]
fn version_is_the_tag_without_a_leading_v() {
    assert_eq!(version_from_tag("v0.8.0-testing.1"), "0.8.0-testing.1");
    assert_eq!(version_from_tag("v0.7.0"), "0.7.0");
    assert_eq!(version_from_tag("0.7.0"), "0.7.0");
    assert_eq!(
        version_from_tag("nightly-20261115-abc1234"),
        "nightly-20261115-abc1234"
    );
}

#[test]
fn kytyps5_channels_sort_its_releases_and_drop_the_rest() {
    let (channels, list) = run(&fixture(), &with_channels(KYTYPS5_CHANNELS));
    // Drafts never count; the nightly matches no channel and is not offered at all.
    assert!(
        list.iter()
            .all(|r| r.tag != "v0.9.0-testing.1" && !r.tag.contains("nightly"))
    );
    let tags: Vec<_> = list
        .iter()
        .map(|r| (r.tag.as_str(), r.channel.as_str(), r.installable))
        .collect();
    assert_eq!(
        tags,
        vec![
            ("v0.8.0-testing.2", "testing", false),
            ("v0.8.0-testing.1", "testing", true),
            ("v0.7.0", "stable", true),
            ("v0.5.1", "stable", true),
            ("v0.5.0", "stable", true),
            ("v0.4.1", "stable", true),
            ("v0.4.0", "stable", true),
        ]
    );
    assert_eq!(list[1].version, "0.8.0-testing.1");
    assert!(list[1].prerelease);
    assert_eq!(
        list[2].notes_url,
        "https://github.com/my-game-station/kytyps5-gs/releases/tag/v0.7.0"
    );
    assert_eq!(list[2].published_at, "2026-11-15T11:41:00Z");
    // A release missing its checksum file is listed but never offered.
    assert_eq!(
        newest(&channels),
        vec![
            ("stable", Some("v0.7.0")),
            ("testing", Some("v0.8.0-testing.1"))
        ]
    );
    let shown: Vec<_> = channels
        .iter()
        .map(|c| (c.name.as_str(), c.default, c.prerelease))
        .collect();
    assert_eq!(
        shown,
        vec![("Stable", true, false), ("Testing", false, true)]
    );
}

#[test]
fn without_channels_only_full_releases_are_offered_as_stable() {
    let (channels, list) = run(&fixture(), &manifest());
    assert_eq!(channels.len(), 1);
    assert_eq!(
        (
            channels[0].id.as_str(),
            channels[0].name.as_str(),
            channels[0].default,
            channels[0].prerelease
        ),
        ("stable", "Stable", true, false)
    );
    assert_eq!(newest(&channels), vec![("stable", Some("v0.7.0"))]);
    // Pre-releases match no channel.
    assert!(list.iter().all(|r| !r.prerelease && r.channel == "stable"));
    assert_eq!(list.len(), 5);
}

#[test]
fn the_first_matching_channel_takes_a_release() {
    let m = with_channels(
        r#"
[[channels]]
id = "lts"
name = "Long term"
tag = '^v1\.'
[[channels]]
id = "stable"
name = "Stable"
prerelease = false
default = true
[[channels]]
id = "any"
name = "Everything"
"#,
    );
    let releases = vec![
        rel("v2.0.0-rc.1", "2026-11-04T00:00:00Z", true),
        rel("v2.0.0", "2026-11-03T00:00:00Z", false),
        rel("v1.9.0", "2026-11-02T00:00:00Z", false),
    ];
    let (channels, list) = run(&releases, &m);
    let ids: Vec<_> = list
        .iter()
        .map(|r| (r.tag.as_str(), r.channel.as_str()))
        .collect();
    // `v1.9.0` is also a full release, but `lts` comes first.
    assert_eq!(
        ids,
        vec![
            ("v2.0.0-rc.1", "any"),
            ("v2.0.0", "stable"),
            ("v1.9.0", "lts")
        ]
    );
    // `lts` is not the default: the newer default release is offered through it too.
    assert_eq!(
        newest(&channels),
        vec![
            ("lts", Some("v2.0.0")),
            ("stable", Some("v2.0.0")),
            ("any", Some("v2.0.0-rc.1"))
        ]
    );
    assert_eq!(channels.default_id(), "stable");
}

#[test]
fn a_non_default_channel_is_offered_a_newer_default_release() {
    let releases = vec![
        rel("v1.1.0", "2026-11-20T00:00:00Z", false),
        rel("v1.1.0-testing.1", "2026-11-18T00:00:00Z", true),
        rel("v1.0.0", "2026-11-01T00:00:00Z", false),
    ];
    let (channels, _) = run(&releases, &with_channels(KYTYPS5_CHANNELS));
    assert_eq!(
        newest(&channels),
        vec![("stable", Some("v1.1.0")), ("testing", Some("v1.1.0"))]
    );
    // The release keeps its own channel.
    assert_eq!(channels[1].newest.as_ref().unwrap().channel, "stable");
    // An older Stable does not replace a newer testing version.
    let (channels, _) = run(&releases[1..], &with_channels(KYTYPS5_CHANNELS));
    assert_eq!(
        newest(&channels),
        vec![
            ("stable", Some("v1.0.0")),
            ("testing", Some("v1.1.0-testing.1"))
        ]
    );
    // A channel without releases of its own offers nothing.
    let (channels, _) = run(&releases[2..], &with_channels(KYTYPS5_CHANNELS));
    assert_eq!(
        newest(&channels),
        vec![("stable", Some("v1.0.0")), ("testing", None)]
    );
}

#[test]
fn the_first_channel_is_the_default_unless_one_is_marked() {
    let m = with_channels(
        "[[channels]]\nid = \"a\"\nname = \"A\"\n[[channels]]\nid = \"b\"\nname = \"B\"\n",
    );
    let infos = ChannelInfo::of(&m);
    assert_eq!(
        infos.iter().map(|c| c.default).collect::<Vec<_>>(),
        vec![true, false]
    );
    assert_eq!(infos.default_id(), "a");
    // A stored id that no longer exists (an old `beta` or `nightly`) is the default channel.
    assert_eq!(infos.effective(Some("b")), "b");
    assert_eq!(infos.effective(Some("nightly")), "a");
    assert_eq!(infos.effective(None), "a");
}

#[test]
fn manifest_channels_are_validated() {
    let ok = "[[channels]]\nid = \"stable\"\nname = \"Stable\"\n";
    assert!(Manifest::parse(&format!("{MANIFEST}{ok}")).is_ok());
    let nine: String = (0..9)
        .map(|n| format!("[[channels]]\nid = \"c{n}\"\nname = \"C{n}\"\n"))
        .collect();
    let eight: String = (0..8)
        .map(|n| format!("[[channels]]\nid = \"c{n}\"\nname = \"C{n}\"\n"))
        .collect();
    assert!(Manifest::parse(&format!("{MANIFEST}{eight}")).is_ok());
    // An unknown key is tolerated (a newer manifest), not an error.
    assert!(Manifest::parse(&format!("{MANIFEST}{ok}extra = 1\n")).is_ok());
    for (bad, why) in [
        (
            "[[channels]]\nid = \"Stable\"\nname = \"Stable\"\n",
            "invalid channel id",
        ),
        (
            "[[channels]]\nid = \"\"\nname = \"Stable\"\n",
            "invalid channel id",
        ),
        (
            "[[channels]]\nid = \"a_b\"\nname = \"A\"\n",
            "invalid channel id",
        ),
        (
            &format!("[[channels]]\nid = \"{}\"\nname = \"A\"\n", "a".repeat(33)),
            "invalid channel id",
        ),
        (
            "[[channels]]\nid = \"a\"\nname = \"A\"\n[[channels]]\nid = \"a\"\nname = \"B\"\n",
            "duplicate channel id",
        ),
        (
            "[[channels]]\nid = \"a\"\nname = \"A\"\ndefault = true\n[[channels]]\nid = \"b\"\nname = \"B\"\ndefault = true\n",
            "more than one default",
        ),
        (
            "[[channels]]\nid = \"a\"\nname = \"A\"\ntag = \"(\"\n",
            "invalid tag rule",
        ),
        (
            &format!(
                "[[channels]]\nid = \"a\"\nname = \"A\"\ntag = \"{}\"\n",
                "a".repeat(257)
            ),
            "invalid tag rule",
        ),
        ("[[channels]]\nid = \"a\"\nname = \"\"\n", "invalid name"),
        (
            "[[channels]]\nid = \"a\"\nname = \"A\\nB\"\n",
            "invalid name",
        ),
        (
            &format!("[[channels]]\nid = \"a\"\nname = \"{}\"\n", "n".repeat(33)),
            "invalid name",
        ),
        ("[[channels]]\nname = \"A\"\n", "missing field"),
        (nine.as_str(), "more than 8 channels"),
    ] {
        let e = Manifest::parse(&format!("{MANIFEST}{bad}")).expect_err(bad);
        assert!(format!("{e:#}").contains(why), "{bad:?}: {e:#}");
    }
}

#[test]
fn the_kytyps5_manifest_parses() {
    // The root myextension.toml of KytyPS5, as committed.
    let m = Manifest::parse(include_str!("fixtures/kytyps5-myextension.toml")).unwrap();
    assert_eq!(m.id, "kytyps5");
    assert_eq!((m.protocol, m.roles()), (2, vec![Role::Emulator]));
    let infos = ChannelInfo::of(&m);
    let shown: Vec<_> = infos
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str(), c.default, c.prerelease))
        .collect();
    assert_eq!(
        shown,
        vec![
            ("stable", "Stable", true, false),
            ("testing", "Testing", false, true)
        ]
    );
    let (channels, list) = run(&fixture(), &m);
    assert_eq!(
        newest(&channels),
        vec![
            ("stable", Some("v0.7.0")),
            ("testing", Some("v0.8.0-testing.1"))
        ]
    );
    assert!(list.iter().all(|r| !r.tag.contains("nightly")));
}

#[test]
fn any_checksum_source_makes_a_release_installable() {
    let m = manifest();
    let name = "kytyps5-1.0.0-linux-x86_64.tar.zst";
    let make_release = |assets: Vec<GithubAsset>| GithubRelease {
        tag: "v1.0.0".into(),
        prerelease: false,
        published_at: "2026-11-01T00:00:00Z".into(),
        html_url: "https://github.com/o/r/releases/tag/v1.0.0".into(),
        assets,
    };
    let package = |digest| GithubAsset {
        name: name.into(),
        digest,
    };
    let other = |name: &str| GithubAsset {
        name: name.into(),
        digest: None,
    };
    let checksum_assets = [
        vec![package(None), other("SHA256SUMS")],
        vec![package(None), other(&format!("{name}.sha256"))],
        vec![package(Some("sha256:abc".into()))],
        vec![package(None), other("pkg.sum")],
    ];
    for mut assets in checksum_assets {
        let first = make_release(assets.clone());
        let manifest = if assets.iter().any(|a| a.name == "pkg.sum") {
            Manifest::parse(&MANIFEST.replace(
                "sha256_asset = \"{asset}.sha256\"",
                "sha256_asset = \"pkg.sum\"",
            ))
            .unwrap()
        } else {
            m.clone()
        };
        let (chan, list) = run(&[first], &manifest);
        assert!(list[0].installable, "{assets:?}");
        assert_eq!(newest(&chan)[0].1, Some("v1.0.0"), "{assets:?}");
        assets.pop();
        let (chan, list) = run(&[make_release(assets)], &manifest);
        assert!(!list[0].installable);
        assert_eq!(newest(&chan)[0].1, None);
    }
}

#[test]
fn missing_assets_or_no_release_section_offer_nothing() {
    let mut no_sum = rel("v1.0.0", "2026-11-01T00:00:00Z", false);
    no_sum.assets.pop();
    let (channels, list) = run(&[no_sum], &manifest());
    assert!(channels[0].newest.is_none() && !list[0].installable);

    let source_only = Manifest::parse(&MANIFEST.replace(
        "[install.release]\nasset = \"kytyps5-{version}-linux-{arch}.tar.zst\"\nsha256_asset = \"{asset}.sha256\"\n",
        "[install.source]\nbuild = [[\"true\"]]\nstage = [[\"true\"]]\n",
    )).unwrap();
    let (channels, list) = run(&fixture(), &source_only);
    assert!(channels.iter().all(|c| c.newest.is_none()));
    assert!(list.iter().all(|r| !r.installable));
    // Another architecture has no packages here.
    let m = with_channels(KYTYPS5_CHANNELS);
    let (channels, _) = classify(&fixture(), &ChannelRules::of(&m), &m, "aarch64");
    assert!(channels.iter().all(|c| c.newest.is_none()));
}

#[test]
fn a_refused_release_is_no_longer_offered() {
    let m = with_channels(KYTYPS5_CHANNELS);
    let (channels, releases) = run(&fixture(), &m);
    let mut list = ReleaseList {
        channels,
        releases,
        ..Default::default()
    };
    list.refuse("v0.8.0-testing.1");
    // Testing falls back to nothing newer of its own; Stable is untouched.
    assert_eq!(
        newest(&list.channels),
        vec![("stable", Some("v0.7.0")), ("testing", None)]
    );
    assert_eq!(list.channels[1].name, "Testing");
}

#[test]
fn a_release_list_from_an_older_host_reads_without_channels() {
    let old = r#"{"channels": {"stable": {"tag": "v1.0.0", "version": "1.0.0", "channel": "stable", "published_at": "", "prerelease": false, "installable": true, "notes_url": ""}},
        "releases": [{"tag": "v1.0.0", "version": "1.0.0", "channel": "beta", "published_at": "", "prerelease": false, "installable": true, "notes_url": ""}],
        "rules_tag": "v1.0.0"}"#;
    let list: ReleaseList = serde_json::from_str(old).unwrap();
    assert!(list.channels.is_empty());
    assert_eq!(list.releases[0].channel, "beta");
}

#[test]
fn channel_newest_comes_from_the_full_list_also_after_a_refusal() {
    // Forty Testing builds newer than the one Stable release.
    let mut releases: Vec<_> = (1..=40)
        .rev()
        .map(|n| {
            rel(
                &format!("v1.0.0-testing.{n}"),
                &format!("2026-11-{:02}T{:02}:00:00Z", 2 + n / 24, n % 24),
                true,
            )
        })
        .collect();
    releases.push(rel("v0.9.0", "2026-11-01T00:00:00Z", false));
    let (channels, list) = run(&releases, &with_channels(KYTYPS5_CHANNELS));
    assert_eq!(list.len(), 41, "the stored list is not cut");
    assert_eq!(
        newest(&channels),
        vec![
            ("stable", Some("v0.9.0")),
            ("testing", Some("v1.0.0-testing.40"))
        ]
    );
    let mut stored = ReleaseList {
        channels,
        releases: list,
        ..Default::default()
    };
    stored.refuse("v1.0.0-testing.40");
    assert_eq!(
        newest(&stored.channels),
        vec![
            ("stable", Some("v0.9.0")),
            ("testing", Some("v1.0.0-testing.39"))
        ]
    );
}

struct One(Vec<u8>, std::sync::Mutex<Vec<String>>);
impl Fetch for One {
    fn bytes(&self, url: &str, _limit: u64) -> Result<Vec<u8>> {
        self.1.lock().unwrap().push(url.into());
        if url.contains("/releases?") {
            Ok(self.0.clone())
        } else {
            Err(NotFound.into())
        }
    }
    fn file(&self, _url: &str, _dest: &Path, _limit: u64) -> Result<()> {
        unreachable!()
    }
}

#[test]
fn list_releases_reads_one_page_and_skips_drafts() {
    let fetch = One(
        include_bytes!("fixtures/kytyps5-releases.json").to_vec(),
        Default::default(),
    );
    let list = list_releases(
        &fetch,
        "https://api.github.com",
        "my-game-station",
        "kytyps5-gs",
    )
    .unwrap();
    assert_eq!(
        *fetch.1.lock().unwrap(),
        vec![
            "https://api.github.com/repos/my-game-station/kytyps5-gs/releases?per_page=100"
                .to_string()
        ]
    );
    assert_eq!(list.len(), 8);
    assert_eq!(list[0].tag, "v0.8.0-nightly.20261117");
    assert!(list.iter().all(|r| r.tag != "v0.9.0-testing.1"));
    assert!(parse_releases(b"{\"message\":\"Not Found\"}").is_err());
}
