//! Release channels read from a project's GitHub releases.
//!
//! Each emulator declares its channels in `[[channels]]` of `myextension.toml` (see
//! `docs/extensions/STANDARD.md`); without any it has one Stable channel of full releases. The
//! host reads the channels from the manifest at the newest published release, and from the
//! installed manifest when that file is missing (404) or is another emulator's. A newest-tag
//! manifest MyGS cannot read fails the read. A release whose manifest speaks another protocol
//! (or cannot be read) is refused, so each channel offers its newest release this host can use.
use crate::forge::{self, Forge, Latest, ListedRelease, Listing};
use crate::install::{Fetch, RepoRef};
use crate::manifest::{Manifest, ManifestChannel, channel_tag_regex};
use crate::version::{newer_test, newest_test, numbered};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// At most this many releases are listed (newest first).
pub const LIST_LIMIT: usize = 30;

/// One release asset as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubAsset {
    pub name: String,
    pub digest: Option<String>,
}

/// One release as GitHub lists it (drafts are already left out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRelease {
    pub tag: String,
    pub prerelease: bool,
    pub published_at: String,
    pub html_url: String,
    pub assets: Vec<GithubAsset>,
}

/// One release as MyGS offers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub version: String,
    /// The id of the channel the release belongs to.
    pub channel: String,
    pub published_at: String,
    pub prerelease: bool,
    /// The package asset and its checksum file are both present.
    pub installable: bool,
    pub notes_url: String,
}

/// One channel as MyGS offers it: what the manifest declares and its newest installable
/// release (for a non-default channel, the default channel's when that is newer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub default: bool,
    /// The channel carries pre-releases (its rule asks for GitHub's pre-release flag).
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest: Option<Release>,
}

impl ChannelInfo {
    /// The channels of a manifest, without releases.
    pub fn of(manifest: &Manifest) -> Vec<ChannelInfo> {
        manifest
            .channel_list()
            .iter()
            .map(ChannelInfo::declared)
            .collect()
    }

    fn declared(c: &ManifestChannel) -> ChannelInfo {
        ChannelInfo {
            id: c.id.clone(),
            name: c.name.clone(),
            default: c.default,
            prerelease: c.prerelease == Some(true),
            newest: None,
        }
    }
}

/// Look up channels by id.
pub trait ChannelLookup {
    /// The channel of `id`.
    fn channel(&self, id: &str) -> Option<&ChannelInfo>;
    /// The default channel's id (empty for an empty list).
    fn default_id(&self) -> &str;
    /// `id` when that channel exists, else the default channel's id.
    fn effective(&self, id: Option<&str>) -> String {
        match id.and_then(|id| self.channel(id)) {
            Some(c) => c.id.clone(),
            None => self.default_id().to_owned(),
        }
    }
}

impl ChannelLookup for [ChannelInfo] {
    fn channel(&self, id: &str) -> Option<&ChannelInfo> {
        self.iter().find(|c| c.id == id)
    }
    fn default_id(&self) -> &str {
        self.iter()
            .find(|c| c.default)
            .or(self.first())
            .map_or("", |c| c.id.as_str())
    }
}

/// A `.releases.json` written by an older host kept channels as an object: read it as none.
fn lenient_channels<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<ChannelInfo>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

/// The version a tag stands for: the tag without a leading `v`.
pub fn version_from_tag(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

fn github_release(r: ListedRelease) -> GithubRelease {
    let ListedRelease { release, html_url } = r;
    GithubRelease {
        tag: release.tag,
        prerelease: release.prerelease,
        published_at: release.published_at,
        html_url,
        assets: release
            .assets
            .into_iter()
            .map(|a| GithubAsset {
                name: a.name,
                digest: a.digest,
            })
            .collect(),
    }
}

/// `GET <api>/repos/<owner>/<repo>/releases?per_page=100`, newest first, drafts left out.
pub fn list_releases(
    fetch: &(impl Fetch + ?Sized),
    api: &str,
    owner: &str,
    repo: &str,
) -> Result<Vec<GithubRelease>> {
    let repo = RepoRef {
        host: "github.com".into(),
        owner: owner.into(),
        repo: repo.into(),
        tag: None,
        forge: Some(Forge::GitHub),
    };
    list_releases_for(fetch, Forge::GitHub, api, &repo)
}

/// A repository's release list read from its forge.
pub fn list_releases_for(
    fetch: &(impl Fetch + ?Sized),
    forge: Forge,
    api: &str,
    repo: &RepoRef,
) -> Result<Vec<GithubRelease>> {
    Ok(forge::list_releases(fetch, forge, api, repo)?
        .releases
        .into_iter()
        .map(github_release)
        .collect())
}

/// The JSON of GitHub's release list.
pub fn parse_releases(bytes: &[u8]) -> Result<Vec<GithubRelease>> {
    parse_releases_for(Forge::GitHub, bytes)
}

/// The release list JSON of a forge, normalised.
pub fn parse_releases_for(forge: Forge, bytes: &[u8]) -> Result<Vec<GithubRelease>> {
    Ok(forge::parse_releases(forge, bytes)?
        .into_iter()
        .map(github_release)
        .collect())
}

fn tag_ok(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 100
        && t != "."
        && !t.contains("..")
        && t.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// One channel's rule: an optional regular expression on the tag and, optionally, the
/// pre-release flag.
#[derive(Debug, Clone)]
struct Rule {
    info: ChannelInfo,
    tag: Option<regex::Regex>,
    prerelease: Option<bool>,
}

impl Rule {
    fn matches(&self, tag: &str, prerelease: bool) -> bool {
        self.tag.as_ref().is_none_or(|t| t.is_match(tag))
            && self.prerelease.is_none_or(|p| p == prerelease)
    }
}

/// Which channel a release belongs to: the first channel, in manifest order, whose rule takes
/// it.
#[derive(Debug, Clone)]
pub struct ChannelRules {
    rules: Vec<Rule>,
}

impl ChannelRules {
    /// The rules of a manifest's channels (declared, or the implicit Stable channel).
    pub fn of(manifest: &Manifest) -> Self {
        let rules = manifest
            .channel_list()
            .iter()
            .map(|c| Rule {
                info: ChannelInfo::declared(c),
                // The manifest was validated, so the rule compiles; one that did not would
                // take nothing rather than everything.
                tag: c.tag.as_deref().map(|t| {
                    channel_tag_regex(t).unwrap_or_else(|_| regex::Regex::new("$^").expect("regex"))
                }),
                prerelease: c.prerelease,
            })
            .collect();
        Self { rules }
    }

    /// The channel id of one release; `None` when no channel takes it.
    pub fn channel_of(&self, r: &GithubRelease) -> Option<&str> {
        self.channel_of_tag(&r.tag, r.prerelease)
    }

    /// The channel id of a tag with its pre-release flag; `None` when no channel takes it.
    pub fn channel_of_tag(&self, tag: &str, prerelease: bool) -> Option<&str> {
        self.rules
            .iter()
            .find(|rule| rule.matches(tag, prerelease))
            .map(|rule| rule.info.id.as_str())
    }

    /// The channels, in order, without releases.
    pub fn channels(&self) -> Vec<ChannelInfo> {
        self.rules.iter().map(|r| r.info.clone()).collect()
    }
}

/// `r` as MyGS offers it in `channel`.
fn offered(r: &GithubRelease, channel: &str, manifest: &Manifest, arch: &str) -> Release {
    let version = version_from_tag(&r.tag).to_string();
    let installable = if manifest.recomp {
        let assets: Vec<forge::Asset> = r
            .assets
            .iter()
            .map(|a| forge::Asset {
                name: a.name.clone(),
                url: String::new(),
                size: 0,
                digest: a.digest.clone(),
            })
            .collect();
        crate::install::pick_recomp_asset(&assets, std::env::consts::OS, arch, &manifest.id)
            .is_some_and(|package| {
                let per_asset = format!("{}.sha256", package.name);
                package.digest.is_some()
                    || r.assets
                        .iter()
                        .any(|a| a.name == per_asset || a.name == "SHA256SUMS")
            })
    } else {
        manifest
            .release_asset_for(&version, arch)
            .is_some_and(|(asset, sum)| {
                let Some(package) = r.assets.iter().find(|a| a.name == asset) else {
                    return false;
                };
                let per_asset = format!("{asset}.sha256");
                package.digest.is_some()
                    || r.assets
                        .iter()
                        .any(|a| a.name == sum || a.name == per_asset || a.name == "SHA256SUMS")
            })
    };
    Release {
        tag: r.tag.clone(),
        version,
        channel: channel.to_owned(),
        published_at: r.published_at.clone(),
        prerelease: r.prerelease,
        installable,
        notes_url: r.html_url.clone(),
    }
}

/// The releases MyGS offers (newest first, all of them; replies list at most [`LIST_LIMIT`]) and
/// every channel with its newest release. `manifest` names the package assets; without
/// `[install.release]` nothing is installable. A release no channel takes is left out.
pub fn classify(
    releases: &[GithubRelease],
    rules: &ChannelRules,
    manifest: &Manifest,
    arch: &str,
) -> (Vec<ChannelInfo>, Vec<Release>) {
    let mut list: Vec<Release> = Vec::new();
    for r in releases {
        let Some(channel) = rules.channel_of(r) else {
            continue;
        };
        list.push(offered(r, channel, manifest, arch));
    }
    let channels = channels_of(rules.channels(), &list);
    (channels, list)
}

/// Each channel's newest installable release; a non-default channel offers the default
/// channel's newest when that is newer (a Testing follower still gets a newer Stable). A
/// channel without releases of its own offers nothing.
fn channels_of(mut channels: Vec<ChannelInfo>, list: &[Release]) -> Vec<ChannelInfo> {
    let newest = |c: &str| {
        list.iter()
            .find(|r| r.installable && r.channel == c)
            .cloned()
    };
    let default = newest(channels.default_id());
    for c in &mut channels {
        let own = newest(&c.id);
        c.newest = match (own, &default) {
            (Some(a), Some(d)) if !c.default && d.published_at > a.published_at => Some(d.clone()),
            (own, _) => own,
        };
    }
    channels
}

impl<F: Fetch> crate::install::Installer<F> {
    /// The project's `myextension.toml` at `tag` (raw file, no API request).
    pub fn manifest_text_at(&self, owner: &str, repo: &str, tag: &str) -> Result<String> {
        let repo = RepoRef {
            host: "github.com".into(),
            owner: owner.into(),
            repo: repo.into(),
            tag: None,
            forge: Some(Forge::GitHub),
        };
        self.manifest_text_for(&repo, tag)
    }

    /// The project's `myextension.toml` at `tag` on its forge. Forge raw access wants a
    /// commit for the non-GitHub hosts, so the tag is resolved there first.
    pub fn manifest_text_for(&self, repo: &RepoRef, tag: &str) -> Result<String> {
        let b = self.file_at(repo, tag, "myextension.toml", 64 * 1024)?;
        String::from_utf8(b).context("myextension.toml is not valid UTF-8")
    }

    /// Whether the project has a `recomplauncher.json` at `tag`.
    pub(crate) fn has_launcher(&self, repo: &RepoRef, tag: &str) -> Result<bool> {
        match self.file_at(repo, tag, "recomplauncher.json", 256 * 1024) {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<crate::install::NotFound>().is_some() => Ok(false),
            Err(e) => Err(e.context(format!("cannot read recomplauncher.json at {tag}"))),
        }
    }

    fn file_at(&self, repo: &RepoRef, tag: &str, file: &str, limit: u64) -> Result<Vec<u8>> {
        ensure!(tag_ok(tag), "invalid tag {tag:?}");
        let forge = repo.forge.unwrap_or(Forge::GitHub);
        let reference = match forge {
            Forge::GitHub => tag.to_string(),
            _ => self.commit_for(repo, forge, tag)?,
        };
        self.fetch.bytes(
            &forge::raw_file_url(&self.raw, repo, &reference, file),
            limit,
        )
    }

    /// The release list of a repository, sorted into channels. The channels come from
    /// `myextension.toml` at the newest release, or from `manifest` (the installed or
    /// inspected one) when the project has no such file at that tag (HTTP 404), or the file is
    /// invalid or names another emulator. Any other failure of that read fails the whole read,
    /// so a passing network error never changes the channels. `known` is what an earlier read
    /// found at a tag (`(tag, text)`, `None` text for a 404), so it is not read again.
    pub fn read_releases(
        &self,
        owner: &str,
        repo: &str,
        manifest: &Manifest,
        known: Option<(&str, Option<&str>)>,
    ) -> Result<ReleaseList> {
        let repo = RepoRef {
            host: "github.com".into(),
            owner: owner.into(),
            repo: repo.into(),
            tag: None,
            forge: Some(Forge::GitHub),
        };
        self.read_releases_for(&repo, manifest, known)
    }

    /// `read_releases` for a repository on its forge.
    pub fn read_releases_for(
        &self,
        repo: &RepoRef,
        manifest: &Manifest,
        known: Option<(&str, Option<&str>)>,
    ) -> Result<ReleaseList> {
        let forge = repo.forge.unwrap_or(Forge::GitHub);
        let mut listing = forge::list_releases(&self.fetch, forge, &self.api, repo)?;
        // A stable release on a later page, or with a tag MyGS cannot use, still counts.
        if forge.marks_prereleases() && listing.only_tests() {
            match self.latest_stable(repo, forge)? {
                Latest::None => {}
                Latest::Unusable(_) => listing.hidden_stable = true,
                Latest::Release(stable) => {
                    listing.releases.push(*stable);
                    listing
                        .releases
                        .sort_by(|a, b| b.published_at.cmp(&a.published_at));
                }
            }
        }
        self.sort_listing(repo, listing, manifest, known)
    }

    /// `read_releases_for` for a release list already read.
    pub(crate) fn sort_listing(
        &self,
        repo: &RepoRef,
        listing: Listing,
        manifest: &Manifest,
        known: Option<(&str, Option<&str>)>,
    ) -> Result<ReleaseList> {
        let marked = repo.forge.unwrap_or(Forge::GitHub).marks_prereleases();
        let only_tests = marked && listing.only_tests();
        let releases: Vec<GithubRelease> =
            listing.releases.into_iter().map(github_release).collect();
        // The release that is offered describes the channels: the newest one, or the test
        // release an install without a tag takes.
        let picked = releases
            .iter()
            .filter(|r| only_tests && offered(r, "", manifest, &self.arch).installable);
        let picked = newest_test(picked, |r| (&r.tag, &r.published_at));
        let newest = picked.or(releases.first()).map(|r| r.tag.clone());
        let text = match (&newest, known) {
            (Some(t), Some((k, text))) if k == t => text.map(str::to_owned),
            (Some(t), _) => match self.manifest_text_for(repo, t) {
                Ok(text) => Some(text),
                Err(e) if e.downcast_ref::<crate::install::NotFound>().is_some() => None,
                Err(e) => return Err(e.context(format!("cannot read myextension.toml at {t}"))),
            },
            (None, _) => None,
        };
        let parsed = match text.as_deref() {
            // A protocol this host does not speak is a refused release, not a failed read.
            Some(t) if other_protocol(t) => None,
            // Of several test releases, one that cannot be read is passed over.
            Some(t) if only_tests && Manifest::parse(t).is_err() => None,
            Some(t) => Some(Manifest::parse(t).with_context(|| {
                format!(
                    "cannot read myextension.toml at {}",
                    newest.as_deref().unwrap_or_default()
                )
            })?),
            None => None,
        };
        let newest_usable = text.is_none() || parsed.as_ref().is_some_and(Manifest::usable);
        let declared = parsed.filter(|m| m.usable() && m.id == manifest.id);
        let rules = ChannelRules::of(declared.as_ref().unwrap_or(manifest));
        let (channels, list) = classify(&releases, &rules, manifest, &self.arch);
        let tests = releases
            .iter()
            .filter(|_| only_tests)
            .map(|r| {
                let channel = rules.channel_of(r).unwrap_or_default();
                offered(r, channel, manifest, &self.arch)
            })
            .collect();
        let published = releases
            .iter()
            .map(|r| PublishedRelease {
                tag: r.tag.clone(),
                version: version_from_tag(&r.tag).to_owned(),
                published_at: r.published_at.clone(),
                prerelease: Some(marked && r.prerelease),
            })
            .collect();
        let mut found = ReleaseList {
            channels,
            releases: list,
            published,
            tests,
            recomp: manifest.recomp,
            manifest_tag: newest.clone(),
            manifest: text,
            refused: Vec::new(),
        };
        found.settle();
        let mut checked: Vec<String> = newest.iter().cloned().collect();
        // A test release without either file cannot be installed; the next one takes its place.
        let bare = |tag: &str| anyhow::Ok(only_tests && !self.has_launcher(repo, tag)?);
        if !newest_usable {
            found.refuse(newest.as_deref().unwrap_or_default());
        } else if let Some(tag) = newest.as_deref().filter(|_| found.manifest.is_none())
            && bare(tag)?
        {
            found.skip(tag);
        }
        // shortcut: usable tags are read again at every check; remember them in ReleaseList when checks become frequent.
        for _ in 0..LIST_LIMIT {
            let Some(tag) = found
                .channels
                .iter()
                .filter_map(|c| c.newest.as_ref())
                .chain(found.newest_test())
                .chain(found.newest_unnumbered())
                .map(|r| r.tag.clone())
                .find(|t| !checked.contains(t))
            else {
                break;
            };
            checked.push(tag.clone());
            match self.manifest_text_for(repo, &tag) {
                Ok(text) => {
                    if !Manifest::parse(&text).is_ok_and(|m| m.usable()) {
                        found.refuse(&tag);
                    }
                }
                Err(e) if e.downcast_ref::<crate::install::NotFound>().is_some() => {
                    if bare(&tag)? {
                        found.skip(&tag);
                    }
                }
                Err(e) => return Err(e.context(format!("cannot read myextension.toml at {tag}"))),
            }
        }
        Ok(found)
    }
}

/// Whether `text` names a protocol this host does not speak. Read before the typed parse, so a
/// later protocol that changes the shape of other keys is still recognised.
fn other_protocol(text: &str) -> bool {
    let protocol = toml::from_str::<toml::Table>(text)
        .ok()
        .and_then(|t| t.get("protocol")?.as_integer());
    protocol.is_some_and(|p| !u32::try_from(p).is_ok_and(crate::protocol::supported))
}

/// A published release whatever its channel (also one no channel takes): what the installed
/// version is compared with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedRelease {
    pub tag: String,
    pub version: String,
    pub published_at: String,
    /// The forge's pre-release mark; `None` in a list from an older host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease: Option<bool>,
}

/// What `read_releases` found; stored per emulator as `.releases.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseList {
    /// Every channel in manifest order, each with its newest release.
    #[serde(default, deserialize_with = "lenient_channels")]
    pub channels: Vec<ChannelInfo>,
    /// The releases some channel takes, newest first (all of them; replies show the first
    /// [`LIST_LIMIT`]).
    pub releases: Vec<Release>,
    /// Every release GitHub listed (drafts left out), newest first. Empty means the project
    /// has no release at all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub published: Vec<PublishedRelease>,
    /// Every test release while the project has no stable one, also those no channel takes
    /// (their `channel` is empty). Empty once a stable release exists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<Release>,
    /// The channels are MyGS's own (a recomp), so its order of test releases holds in them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recomp: bool,
    /// The newest tag `myextension.toml` was read at (also when it had none there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_tag: Option<String>,
    /// The text of `myextension.toml` at `manifest_tag`; `None` when the tag has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<String>,
    /// Tags an install refused (no package for the tag's version): never installable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<String>,
}

impl ReleaseList {
    /// Mark `tag` not installable, now and after later reads, and sort the channels again.
    pub fn refuse(&mut self, tag: &str) {
        if !self.refused.iter().any(|t| t == tag) {
            self.refused.push(tag.to_string());
        }
        self.skip(tag);
    }

    /// Mark `tag` not installable in this list only: a later read decides anew.
    pub(crate) fn skip(&mut self, tag: &str) {
        let listed = self.releases.iter_mut().chain(&mut self.tests);
        for r in listed.filter(|r| r.tag == tag) {
            r.installable = false;
        }
        self.channels = channels_of(std::mem::take(&mut self.channels), &self.releases);
        self.settle();
    }

    /// A recomp's Beta channel offers the test release an install without a tag takes.
    fn settle(&mut self) {
        let Some(test) = self.newest_test().filter(|_| self.recomp).cloned() else {
            return;
        };
        for channel in self.channels.iter_mut().filter(|c| c.prerelease) {
            channel.newest = Some(test.clone());
        }
    }

    /// A list written by a host from before declared channels has no channels, and its
    /// releases name the old fixed ones: sort them again with `rules` (the installed
    /// manifest's), keeping every release as published.
    pub fn upgrade(&mut self, rules: &ChannelRules) {
        if !self.channels.is_empty() {
            return;
        }
        if self.published.is_empty() {
            self.published = self
                .releases
                .iter()
                .map(|r| PublishedRelease {
                    tag: r.tag.clone(),
                    version: r.version.clone(),
                    published_at: r.published_at.clone(),
                    prerelease: Some(r.prerelease),
                })
                .collect();
        }
        self.releases
            .retain_mut(|r| match rules.channel_of_tag(&r.tag, r.prerelease) {
                Some(c) => {
                    r.channel = c.to_owned();
                    true
                }
                None => false,
            });
        self.channels = channels_of(rules.channels(), &self.releases);
    }

    fn installable_tests(&self) -> impl Iterator<Item = &Release> {
        self.tests.iter().filter(|r| r.installable)
    }

    /// The test release an install without a tag takes while there is no stable one: the
    /// highest numbered one that can be installed, else the latest other one.
    pub fn newest_test(&self) -> Option<&Release> {
        newest_test(self.installable_tests(), |r| (&r.tag, &r.published_at))
    }

    fn newest_unnumbered(&self) -> Option<&Release> {
        let others = self.installable_tests().filter(|r| !numbered(&r.tag));
        newest_test(others, |r| (&r.tag, &r.published_at))
    }

    /// The test release to name beside the installed one, and whether it is an update of it.
    /// An installed release that is not numbered also gets a later one of its kind; without a
    /// publish date (the list does not show it) it gets the latest of its kind, and a numbered
    /// one only when no other kind is left.
    pub fn next_test(&self, tag: &str, date: Option<&str>) -> Option<(&Release, bool)> {
        let installed = (tag, date.unwrap_or_default());
        let follows =
            |r: &&Release| r.tag != tag && newer_test((&r.tag, &r.published_at), installed);
        let newest = self.newest_test()?;
        let kind = self.newest_unnumbered().filter(|_| !numbered(tag));
        let choices = match kind {
            Some(kind) if date.is_none() => [Some(kind), None],
            kind => [Some(newest), kind],
        };
        let next = choices.into_iter().flatten().find(follows);
        Some((next.unwrap_or(newest), next.is_some()))
    }

    /// The releases to choose from, newest first, at most [`LIST_LIMIT`]: those of the channels,
    /// and test releases no channel takes with `channel` null. The one offered and the newest that
    /// each channel names are always there.
    pub fn choices(&self, offered: Option<&str>) -> Vec<Value> {
        let mut all: Vec<&Release> = self.releases.iter().collect();
        all.extend(self.tests.iter().filter(|r| r.channel.is_empty()));
        all.sort_by(|a, b| b.published_at.cmp(&a.published_at));
        let named = self.channels.iter().filter_map(|c| c.newest.as_ref());
        let named: Vec<&str> = named.map(|r| r.tag.as_str()).chain(offered).collect();
        let keep: Vec<bool> = all
            .iter()
            .map(|r| named.contains(&r.tag.as_str()))
            .collect();
        for at in (0..all.len()).rev().filter(|at| !keep[*at]) {
            if all.len() > LIST_LIMIT {
                all.remove(at);
            }
        }
        let mut choices: Vec<Value> = all.into_iter().map(|r| serde_json::json!(r)).collect();
        for choice in choices.iter_mut().filter(|c| c["channel"] == "") {
            choice["channel"] = Value::Null;
        }
        choices
    }

    /// Whether the forge marks the release of `tag` (without one, of `version`) as a
    /// pre-release. `None` when the list does not know it.
    pub fn prerelease(&self, tag: Option<&str>, version: &str) -> Option<bool> {
        let is = |t: &str, v: &str| tag.map_or(v == version, |tag| t == tag);
        self.published
            .iter()
            .find(|r| is(&r.tag, &r.version))
            .and_then(|r| r.prerelease)
            .or_else(|| {
                self.releases
                    .iter()
                    .find(|r| is(&r.tag, &r.version))
                    .map(|r| r.prerelease)
            })
    }

    /// The publish date of the installed version, from every published release (also one no
    /// channel takes). `None` when GitHub does not list it (a source build, or deleted).
    pub fn published_at(&self, version: &str) -> Option<&str> {
        self.releases
            .iter()
            .find(|r| r.version == version)
            .map(|r| r.published_at.as_str())
            .or_else(|| {
                self.published
                    .iter()
                    .find(|r| r.version == version)
                    .map(|r| r.published_at.as_str())
            })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn other_protocol_is_false_for_2_and_3() {
        for (p, other) in [(1, true), (2, false), (3, false), (4, true)] {
            assert_eq!(
                super::other_protocol(&format!("protocol = {p}\n")),
                other,
                "{p}"
            );
        }
        assert!(!super::other_protocol("id = \"x\"\n"), "no protocol key");
    }
}
