//! Git forge rules: forge kinds, release listing, raw file and commit URLs, and release JSON
//! normalised per host.
use crate::install::{Fetch, NotFound, RepoRef};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The Git hosts MyGS can read releases from. `Gitea` covers Forgejo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    #[default]
    GitHub,
    GitLab,
    Gitea,
    Bitbucket,
}

impl Forge {
    /// The forge of a well-known host, without a network request.
    pub fn from_host(host: &str) -> Option<Forge> {
        match host.to_ascii_lowercase().as_str() {
            "github.com" => Some(Forge::GitHub),
            "gitlab.com" => Some(Forge::GitLab),
            "bitbucket.org" => Some(Forge::Bitbucket),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Forge::GitHub => "github",
            Forge::GitLab => "gitlab",
            Forge::Gitea => "gitea",
            Forge::Bitbucket => "bitbucket",
        }
    }

    /// Whether the forge marks pre-releases. GitLab only knows releases that are not published
    /// yet, and Bitbucket has none.
    pub fn marks_prereleases(self) -> bool {
        matches!(self, Forge::GitHub | Forge::Gitea)
    }
}

/// The host is not a recognised Git forge.
#[derive(Debug)]
pub struct ForgeUnknown;

impl std::fmt::Display for ForgeUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("forge-unknown")
    }
}

impl std::error::Error for ForgeUnknown {}

/// The forge has no release list (Bitbucket).
#[derive(Debug)]
pub struct ReleasesUnavailable;

impl std::fmt::Display for ReleasesUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("releases-unavailable")
    }
}

impl std::error::Error for ReleasesUnavailable {}

/// One release asset, normalised across forges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub digest: Option<String>,
}

/// One release, normalised across forges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
    /// Empty when the forge gives none.
    pub published_at: String,
    pub assets: Vec<Asset>,
}

/// A release with the metadata the channels list needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedRelease {
    pub release: Release,
    pub html_url: String,
}

impl std::ops::Deref for ListedRelease {
    type Target = Release;
    fn deref(&self) -> &Release {
        &self.release
    }
}

fn tag_ok(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 100
        && t != "."
        && !t.contains("..")
        && t.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

/// Percent-encode a URL path segment or project path (GitLab's `group%2Frepo`).
pub fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encode_segments(path: &str) -> String {
    path.split('/')
        .map(encode_path)
        .collect::<Vec<_>>()
        .join("/")
}

fn digest(value: &Value) -> Option<String> {
    value
        .get("digest")
        .and_then(Value::as_str)
        .or_else(|| value.get("sha256").and_then(Value::as_str))
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
}

fn plain_assets(value: &Value) -> Vec<Asset> {
    value["assets"]
        .as_array()
        .map(|assets| {
            assets
                .iter()
                .filter_map(|a| {
                    let name = a["name"].as_str()?.to_string();
                    let url = a["browser_download_url"]
                        .as_str()
                        .or_else(|| a["url"].as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(Asset {
                        name,
                        url,
                        size: a["size"].as_u64().unwrap_or(0),
                        digest: digest(a),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The assets of one release as a forge returned it, normalised.
pub fn release_assets(forge: Forge, value: &Value) -> Vec<Asset> {
    match forge {
        Forge::GitLab => gitlab_assets(value),
        _ => plain_assets(value),
    }
}

fn gitlab_assets(value: &Value) -> Vec<Asset> {
    value["assets"]["links"]
        .as_array()
        .map(|links| {
            links
                .iter()
                .filter_map(|l| {
                    let name = l["name"].as_str()?.to_string();
                    let url = l["direct_asset_url"]
                        .as_str()
                        .filter(|u| !u.is_empty())
                        .or_else(|| l["url"].as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(Asset {
                        name,
                        url,
                        size: l["size"].as_u64().unwrap_or(0),
                        digest: digest(l),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A forge's release list, and what it cannot show.
#[derive(Debug, Clone, Default)]
pub struct Listing {
    /// Newest first by publish date, without drafts and invalid tags.
    pub releases: Vec<ListedRelease>,
    /// A stable release is left out for its tag.
    pub hidden_stable: bool,
}

impl Listing {
    /// Every release is a test release; false for an empty list.
    pub fn only_tests(&self) -> bool {
        !self.hidden_stable
            && !self.releases.is_empty()
            && self.releases.iter().all(|r| r.release.prerelease)
    }
}

/// What a forge names as the latest stable release.
pub(crate) enum Latest {
    None,
    Release(Box<ListedRelease>),
    /// There is one, but MyGS cannot use its tag.
    Unusable(String),
}

/// The latest stable release in a forge's answer.
pub(crate) fn latest_from_value(forge: Forge, value: &Value) -> Latest {
    match listed_from_value(forge, value) {
        Some(r) if !r.release.prerelease => Latest::Release(Box::new(r)),
        Some(_) => Latest::None,
        None if value["draft"] == true || value["prerelease"] == true => Latest::None,
        None => Latest::Unusable(value["tag_name"].as_str().unwrap_or_default().to_owned()),
    }
}

fn listed_from_value(forge: Forge, r: &Value) -> Option<ListedRelease> {
    if r["draft"].as_bool().unwrap_or(false) {
        return None;
    }
    let tag = r["tag_name"].as_str().filter(|t| tag_ok(t))?.to_string();
    let prerelease = match forge {
        // GitLab marks a release not yet published as `upcoming_release`; false is stable.
        Forge::GitLab => r["upcoming_release"]
            .as_bool()
            .or_else(|| r["prerelease"].as_bool())
            .unwrap_or(false),
        _ => r["prerelease"].as_bool().unwrap_or(false),
    };
    let assets = release_assets(forge, r);
    let published_at = match forge {
        Forge::GitLab => r["released_at"]
            .as_str()
            .or_else(|| r["published_at"].as_str())
            .or_else(|| r["created_at"].as_str())
            .unwrap_or("")
            .to_string(),
        Forge::Gitea => r["published_at"]
            .as_str()
            .or_else(|| r["created_at"].as_str())
            .unwrap_or("")
            .to_string(),
        _ => r["published_at"].as_str().unwrap_or("").to_string(),
    };
    let html_url = match forge {
        Forge::GitLab => r["_links"]["self"]
            .as_str()
            .or_else(|| r["web_url"].as_str())
            .or_else(|| r["html_url"].as_str()),
        _ => r["html_url"].as_str(),
    }
    .filter(|u| u.starts_with("https://"))
    .unwrap_or("")
    .to_string();
    Some(ListedRelease {
        release: Release {
            tag,
            prerelease,
            published_at,
            assets,
        },
        html_url,
    })
}

/// Normalise a forge release list. Drafts and invalid tags are left out.
pub fn parse_releases(forge: Forge, bytes: &[u8]) -> Result<Vec<ListedRelease>> {
    Ok(parse_listing(forge, bytes)?.0.releases)
}

/// The listing, and how many entries the forge gave.
fn parse_listing(forge: Forge, bytes: &[u8]) -> Result<(Listing, usize)> {
    if forge == Forge::Bitbucket {
        return Err(ReleasesUnavailable.into());
    }
    let list: Value = serde_json::from_slice(bytes)
        .with_context(|| format!("invalid JSON from {}", forge.name()))?;
    let list = list
        .as_array()
        .with_context(|| format!("{} did not return a release list", forge.name()))?;
    let mut out: Vec<ListedRelease> = list
        .iter()
        .filter_map(|r| listed_from_value(forge, r))
        .collect();
    // "Newer" is a later publish date; the forge's order is kept for equal dates.
    out.sort_by(|a, b| b.published_at.cmp(&a.published_at));
    let hidden_stable = list.iter().any(|r| {
        r["draft"] != true && r["prerelease"] != true && !r["tag_name"].as_str().is_some_and(tag_ok)
    });
    let listing = Listing {
        releases: out,
        hidden_stable,
    };
    Ok((listing, list.len()))
}

/// Normalise one release as a forge returned it.
pub fn release_from_value(forge: Forge, value: &Value) -> Option<Release> {
    listed_from_value(forge, value).map(|l| l.release)
}

/// `https://<host>/api/v1/version` answering JSON means Gitea; else
/// `https://<host>/api/v4/projects/<url-encoded path>` answering JSON means GitLab.
pub fn detect(fetch: &(impl Fetch + ?Sized), host: &str, owner: &str, repo: &str) -> Result<Forge> {
    let answers_json = |url: &str| -> bool {
        fetch
            .bytes(url, 1 << 20)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some()
    };
    if answers_json(&format!("https://{host}/api/v1/version")) {
        return Ok(Forge::Gitea);
    }
    let path = encode_path(&format!("{owner}/{repo}"));
    if answers_json(&format!("https://{host}/api/v4/projects/{path}")) {
        return Ok(Forge::GitLab);
    }
    Err(ForgeUnknown.into())
}

pub(crate) fn release_list_url(forge: Forge, api: &str, repo: &RepoRef) -> Result<String> {
    Ok(match forge {
        Forge::GitHub => format!(
            "{api}/repos/{}/{}/releases?per_page=100",
            repo.owner, repo.repo
        ),
        Forge::Gitea => {
            ensure!(
                !repo.owner.contains('/'),
                "Gitea repositories have one owner name"
            );
            format!(
                "https://{}/api/v1/repos/{}/{}/releases?limit=50",
                repo.host, repo.owner, repo.repo
            )
        }
        Forge::GitLab => format!(
            "https://{}/api/v4/projects/{}/releases?per_page=50",
            repo.host,
            encode_path(&format!("{}/{}", repo.owner, repo.repo))
        ),
        Forge::Bitbucket => return Err(ReleasesUnavailable.into()),
    })
}

/// From this many entries on there may be another page: servers set their own limit.
const FULL_PAGE: usize = 30;
/// How many pages are read for a numbered test release.
const PAGES: usize = 5;

/// Fetch and normalise a repository's release list. One page is enough, except when it is full
/// of test releases without a numbered one: that one can be further down.
pub fn list_releases(
    fetch: &(impl Fetch + ?Sized),
    forge: Forge,
    api: &str,
    repo: &RepoRef,
) -> Result<Listing> {
    let url = release_list_url(forge, api, repo)?;
    let bytes = match fetch.bytes(&url, 8 << 20) {
        Ok(bytes) => bytes,
        Err(e) if e.downcast_ref::<NotFound>().is_some() => return Ok(Listing::default()),
        Err(e) => return Err(e),
    };
    let (mut listing, mut entries) = parse_listing(forge, &bytes)?;
    for page in 2..=PAGES {
        let numbered = |r: &ListedRelease| crate::version::numbered(&r.release.tag);
        if entries < FULL_PAGE
            || !forge.marks_prereleases()
            || !listing.only_tests()
            || listing.releases.iter().any(numbered)
        {
            break;
        }
        let bytes = match fetch.bytes(&format!("{url}&page={page}"), 8 << 20) {
            Ok(bytes) => bytes,
            Err(e) if e.downcast_ref::<NotFound>().is_some() => break,
            Err(e) => return Err(e),
        };
        let (next, count) = parse_listing(forge, &bytes)?;
        entries = count;
        listing.hidden_stable |= next.hidden_stable;
        for release in next.releases {
            // A release published meanwhile moves the others down a page.
            if listing.releases.iter().all(|r| r.tag != release.tag) {
                listing.releases.push(release);
            }
        }
    }
    listing
        .releases
        .sort_by(|a, b| b.published_at.cmp(&a.published_at));
    Ok(listing)
}

/// The latest stable release (`tag` None) or the named tag, asked for directly so a long run of
/// newer pre-releases cannot push it off the first page. `None` when the forge has no such release.
pub fn find_release(
    fetch: &(impl Fetch + ?Sized),
    forge: Forge,
    repo: &RepoRef,
    tag: Option<&str>,
) -> Result<Option<ListedRelease>> {
    let value = release_value(fetch, forge, repo, tag)?;
    let found = value.and_then(|value| listed_from_value(forge, &value));
    Ok(found.filter(|r| tag.is_some() || !r.release.prerelease))
}

/// What the forge answers for the latest release or the named tag; `None` on HTTP 404.
pub(crate) fn release_value(
    fetch: &(impl Fetch + ?Sized),
    forge: Forge,
    repo: &RepoRef,
    tag: Option<&str>,
) -> Result<Option<Value>> {
    let url = match forge {
        Forge::Gitea => {
            ensure!(
                !repo.owner.contains('/'),
                "Gitea repositories have one owner name"
            );
            let base = format!(
                "https://{}/api/v1/repos/{}/{}/releases",
                repo.host, repo.owner, repo.repo
            );
            match tag {
                Some(t) => format!("{base}/tags/{}", encode_path(t)),
                None => format!("{base}/latest"),
            }
        }
        Forge::GitLab => {
            let base = format!(
                "https://{}/api/v4/projects/{}/releases",
                repo.host,
                encode_path(&format!("{}/{}", repo.owner, repo.repo))
            );
            match tag {
                Some(t) => format!("{base}/{}", encode_path(t)),
                None => format!("{base}/permalink/latest"),
            }
        }
        _ => return Err(ReleasesUnavailable.into()),
    };
    let bytes = match fetch.bytes(&url, 4 << 20) {
        Ok(bytes) => bytes,
        Err(e) if e.downcast_ref::<NotFound>().is_some() => return Ok(None),
        Err(e) => return Err(e),
    };
    let value = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid JSON from {}", forge.name()))?;
    Ok(Some(value))
}

/// The raw URL of `path` at `reference` (a commit or a tag/branch) on a forge.
pub fn raw_file_url(raw_base: &str, repo: &RepoRef, reference: &str, path: &str) -> String {
    match repo.forge.unwrap_or(Forge::GitHub) {
        Forge::GitHub => format!("{raw_base}/{}/{}/{reference}/{path}", repo.owner, repo.repo),
        Forge::Gitea => format!(
            "https://{}/api/v1/repos/{}/{}/raw/{}?ref={reference}",
            repo.host,
            repo.owner,
            repo.repo,
            encode_segments(path)
        ),
        Forge::GitLab => format!(
            "https://{}/api/v4/projects/{}/repository/files/{}/raw?ref={reference}",
            repo.host,
            encode_path(&format!("{}/{}", repo.owner, repo.repo)),
            encode_path(path)
        ),
        Forge::Bitbucket => format!(
            "https://{}/{}/{}/raw/{reference}/{path}",
            repo.host, repo.owner, repo.repo
        ),
    }
}

/// The API URL that gives the default branch of a repository.
pub fn default_branch_url(forge: Forge, api: &str, repo: &RepoRef) -> String {
    match forge {
        Forge::GitHub => format!("{api}/repos/{}/{}", repo.owner, repo.repo),
        Forge::Gitea => format!(
            "https://{}/api/v1/repos/{}/{}",
            repo.host, repo.owner, repo.repo
        ),
        Forge::GitLab => format!(
            "https://{}/api/v4/projects/{}",
            repo.host,
            encode_path(&format!("{}/{}", repo.owner, repo.repo))
        ),
        Forge::Bitbucket => format!(
            "https://api.bitbucket.org/2.0/repositories/{}/{}",
            repo.owner, repo.repo
        ),
    }
}

/// The API URL that resolves `reference` (tag or branch) to a commit.
pub fn commit_url(forge: Forge, api: &str, repo: &RepoRef, reference: &str) -> String {
    match forge {
        Forge::GitHub => format!(
            "{api}/repos/{}/{}/commits/{reference}",
            repo.owner, repo.repo
        ),
        Forge::Gitea => format!(
            "https://{}/api/v1/repos/{}/{}/commits?sha={}&limit=1",
            repo.host,
            repo.owner,
            repo.repo,
            encode_path(reference)
        ),
        Forge::GitLab => format!(
            "https://{}/api/v4/projects/{}/repository/commits/{reference}",
            repo.host,
            encode_path(&format!("{}/{}", repo.owner, repo.repo))
        ),
        Forge::Bitbucket => format!(
            "https://api.bitbucket.org/2.0/repositories/{}/{}/commit/{reference}",
            repo.owner, repo.repo
        ),
    }
}

/// The URL git clones a repository from.
pub fn clone_url(forge: Forge, clone_base: &str, repo: &RepoRef) -> String {
    match forge {
        Forge::GitHub => format!("{clone_base}/{}/{}", repo.owner, repo.repo),
        Forge::Gitea | Forge::GitLab => {
            format!("https://{}/{}/{}", repo.host, repo.owner, repo.repo)
        }
        Forge::Bitbucket => format!("https://{}/{}/{}.git", repo.host, repo.owner, repo.repo),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::{Installer, parse_repo_url};

    struct NoFetch;
    impl Fetch for NoFetch {
        fn bytes(&self, _: &str, _: u64) -> Result<Vec<u8>> {
            Err(NotFound.into())
        }
        fn file(&self, _: &str, _: &std::path::Path, _: u64) -> Result<()> {
            Err(NotFound.into())
        }
    }

    #[test]
    fn parses_urls_on_every_forge() {
        let r = parse_repo_url("https://github.com/o/r").unwrap();
        assert_eq!(
            (r.host.as_str(), r.owner.as_str(), r.repo.as_str(), r.forge),
            ("github.com", "o", "r", Some(Forge::GitHub))
        );
        assert_eq!(
            parse_repo_url("https://github.com/o/r/tree/v1")
                .unwrap()
                .tag
                .as_deref(),
            Some("v1")
        );
        assert_eq!(
            parse_repo_url("https://github.com/o/r/releases/tag/v2")
                .unwrap()
                .tag
                .as_deref(),
            Some("v2")
        );

        let r = parse_repo_url("https://gitlab.com/group/sub/repo").unwrap();
        assert_eq!(
            (r.host.as_str(), r.owner.as_str(), r.repo.as_str(), r.forge),
            ("gitlab.com", "group/sub", "repo", Some(Forge::GitLab))
        );
        assert_eq!(
            parse_repo_url("https://gitlab.com/group/sub/repo/-/tree/v1")
                .unwrap()
                .tag
                .as_deref(),
            Some("v1")
        );
        assert_eq!(
            parse_repo_url("https://gitlab.com/group/sub/repo/-/releases/v2")
                .unwrap()
                .tag
                .as_deref(),
            Some("v2")
        );

        let r = parse_repo_url("https://codeberg.org/o/r").unwrap();
        assert_eq!(
            (r.host.as_str(), r.owner.as_str(), r.repo.as_str(), r.forge),
            ("codeberg.org", "o", "r", None)
        );
        assert_eq!(
            parse_repo_url("https://codeberg.org/o/r/tree/v1")
                .unwrap()
                .tag
                .as_deref(),
            Some("v1")
        );
        assert_eq!(
            parse_repo_url("https://codeberg.org/o/r/releases/tag/v2")
                .unwrap()
                .tag
                .as_deref(),
            Some("v2")
        );

        let r = parse_repo_url("https://git.example.org/o/r").unwrap();
        assert_eq!(
            (r.host.as_str(), r.owner.as_str(), r.repo.as_str(), r.forge),
            ("git.example.org", "o", "r", None)
        );

        let r = parse_repo_url("https://bitbucket.org/o/r").unwrap();
        assert_eq!(
            (r.host.as_str(), r.owner.as_str(), r.repo.as_str(), r.forge),
            ("bitbucket.org", "o", "r", Some(Forge::Bitbucket))
        );

        assert_eq!(
            parse_repo_url("https://GitHub.com/o/r.git/").unwrap().repo,
            "r"
        );
        for bad in [
            "http://github.com/o/r",
            "https://github.com/o/r/tree/../x",
            "https://github.com/group/sub/r",
            "https://gitlab.com/a/b/c/d/e/r",
            "https://codeberg.org/o",
            "https://host:8443/o/r",
            "https://u@host/o/r",
        ] {
            assert!(parse_repo_url(bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn gitea_releases_normalise() {
        let bytes = include_bytes!("../tests/fixtures/gitea-releases.json");
        let list = parse_releases(Forge::Gitea, bytes).unwrap();
        assert_eq!(list.len(), 2, "{list:?}");
        let stable = list.iter().find(|r| r.tag == "v4.2.0").unwrap();
        assert!(!stable.prerelease);
        assert_eq!(stable.published_at, "2026-12-01T10:00:00Z");
        assert_eq!(
            stable.html_url,
            "https://git.example.org/o/r/releases/tag/v4.2.0"
        );
        let asset = stable
            .assets
            .iter()
            .find(|a| a.name == "app-v4.2.0-linux-x64.zip")
            .unwrap();
        assert_eq!(
            asset.url,
            "https://git.example.org/o/r/releases/download/v4.2.0/app-v4.2.0-linux-x64.zip"
        );
        assert_eq!(asset.size, 123456);
        assert_eq!(asset.digest, None);

        let nightly = list
            .iter()
            .find(|r| r.tag == "nightly-42-abcd1234")
            .unwrap();
        assert!(nightly.prerelease);
        assert_eq!(nightly.assets.len(), 2);
    }

    #[test]
    fn gitlab_releases_normalise() {
        let bytes = include_bytes!("../tests/fixtures/gitlab-releases.json");
        let list = parse_releases(Forge::GitLab, bytes).unwrap();
        assert_eq!(list.len(), 2, "{list:?}");
        let stable = list.iter().find(|r| r.tag == "v1.0.0").unwrap();
        assert!(!stable.prerelease);
        assert_eq!(stable.published_at, "2026-11-02T09:00:00Z");
        assert_eq!(
            stable.html_url,
            "https://gitlab.com/g/sub/app/-/releases/v1.0.0"
        );
        let direct = stable
            .assets
            .iter()
            .find(|a| a.name == "app-v1.0.0-linux-x64.tar.gz")
            .unwrap();
        assert_eq!(
            direct.url,
            "https://gitlab.com/g/sub/app/-/releases/v1.0.0/downloads/app.tar.gz"
        );
        assert_eq!(direct.size, 0);
        let fallback = stable
            .assets
            .iter()
            .find(|a| a.name == "app-v1.0.0-linux-x64.tar.gz.sha256")
            .unwrap();
        assert_eq!(
            fallback.url,
            "https://gitlab.com/g/sub/app/uploads/abc/app.tar.gz.sha256"
        );
        let upcoming = list.iter().find(|r| r.tag == "v2.0.0-rc1").unwrap();
        assert!(upcoming.prerelease);
    }

    #[test]
    fn unknown_forge_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let i = Installer::new(t.path().join("ext"), NoFetch);
        let e = i.prepare("https://example.invalid/o/r").unwrap_err();
        assert!(e.downcast_ref::<ForgeUnknown>().is_some(), "{e:#}");
        assert!(format!("{e:#}").contains("forge-unknown"));
    }

    #[test]
    fn bitbucket_release_install_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let i = Installer::new(t.path().join("ext"), NoFetch);
        let e = i
            .prepare_release("https://bitbucket.org/o/r", "v1.0.0")
            .unwrap_err();
        assert!(e.downcast_ref::<ReleasesUnavailable>().is_some(), "{e:#}");
        assert!(format!("{e:#}").contains("releases-unavailable"));
    }

    #[test]
    fn stable_and_named_releases_are_asked_for_directly() {
        struct Direct;
        impl Fetch for Direct {
            fn bytes(&self, url: &str, _: u64) -> Result<Vec<u8>> {
                let body = match url {
                    "https://g.example/api/v1/repos/o/r/releases/latest"
                    | "https://g.example/api/v1/repos/o/r/releases/tags/v1.0.0" => {
                        r#"{"tag_name":"v1.0.0","prerelease":false,"assets":[]}"#
                    }
                    "https://g.example/api/v1/repos/o/r/releases/tags/nightly-1" => {
                        r#"{"tag_name":"nightly-1","prerelease":true,"assets":[]}"#
                    }
                    "https://l.example/api/v4/projects/o%2Fr/releases/permalink/latest"
                    | "https://l.example/api/v4/projects/o%2Fr/releases/v1.0.0" => {
                        r#"{"tag_name":"v1.0.0","upcoming_release":false,"assets":{"links":[]}}"#
                    }
                    _ => return Err(NotFound.into()),
                };
                Ok(body.as_bytes().to_vec())
            }
            fn file(&self, _: &str, _: &std::path::Path, _: u64) -> Result<()> {
                Err(NotFound.into())
            }
        }
        for (forge, host) in [(Forge::Gitea, "g.example"), (Forge::GitLab, "l.example")] {
            let repo = RepoRef {
                host: host.into(),
                owner: "o".into(),
                repo: "r".into(),
                tag: None,
                forge: Some(forge),
            };
            let latest = find_release(&Direct, forge, &repo, None).unwrap().unwrap();
            assert_eq!(latest.release.tag, "v1.0.0");
            let named = find_release(&Direct, forge, &repo, Some("v1.0.0"))
                .unwrap()
                .unwrap();
            assert_eq!(named.release.tag, "v1.0.0");
            assert!(
                find_release(&Direct, forge, &repo, Some("v0.0.1"))
                    .unwrap()
                    .is_none()
            );
        }
        let repo = RepoRef {
            host: "g.example".into(),
            owner: "o".into(),
            repo: "r".into(),
            tag: None,
            forge: Some(Forge::Gitea),
        };
        let pre = find_release(&Direct, Forge::Gitea, &repo, Some("nightly-1"))
            .unwrap()
            .unwrap();
        assert!(pre.release.prerelease);
        for url in [
            release_list_url(Forge::Gitea, "", &repo).unwrap(),
            release_list_url(Forge::GitLab, "", &repo).unwrap(),
        ] {
            assert!(url.contains("=50"), "{url}");
        }
    }

    #[test]
    fn detection_probes_gitea_first_then_gitlab() {
        struct Probes {
            answers: &'static [(&'static str, &'static str)],
        }
        impl Fetch for Probes {
            fn bytes(&self, url: &str, _: u64) -> Result<Vec<u8>> {
                match self.answers.iter().find(|(u, _)| *u == url) {
                    Some((_, body)) => Ok(body.as_bytes().to_vec()),
                    None => Err(NotFound.into()),
                }
            }
            fn file(&self, _: &str, _: &std::path::Path, _: u64) -> Result<()> {
                Err(NotFound.into())
            }
        }
        let gitea = Probes {
            answers: &[(
                "https://codeberg.org/api/v1/version",
                r#"{"version":"1.22.0"}"#,
            )],
        };
        assert_eq!(
            detect(&gitea, "codeberg.org", "o", "r").unwrap(),
            Forge::Gitea
        );
        let gitlab = Probes {
            answers: &[(
                "https://git.example.com/api/v4/projects/g%2Fsub%2Fr",
                r#"{"id":1,"default_branch":"main"}"#,
            )],
        };
        assert_eq!(
            detect(&gitlab, "git.example.com", "g/sub", "r").unwrap(),
            Forge::GitLab
        );
        let none = Probes { answers: &[] };
        assert!(
            detect(&none, "example.invalid", "o", "r")
                .unwrap_err()
                .downcast_ref::<ForgeUnknown>()
                .is_some()
        );
    }

    #[test]
    fn raw_and_clone_urls_follow_each_forge() {
        let repo = |host: &str, owner: &str, repo: &str, forge: Forge| RepoRef {
            host: host.into(),
            owner: owner.into(),
            repo: repo.into(),
            tag: None,
            forge: Some(forge),
        };
        let gh = repo("github.com", "o", "r", Forge::GitHub);
        assert_eq!(
            raw_file_url(
                "https://raw.githubusercontent.com",
                &gh,
                "abc",
                "myextension.toml"
            ),
            "https://raw.githubusercontent.com/o/r/abc/myextension.toml"
        );
        let gitea = repo("codeberg.org", "o", "r", Forge::Gitea);
        assert_eq!(
            raw_file_url("", &gitea, "abc", "myextension.toml"),
            "https://codeberg.org/api/v1/repos/o/r/raw/myextension.toml?ref=abc"
        );
        let gitlab = repo("gitlab.com", "g/sub", "r", Forge::GitLab);
        assert_eq!(
            raw_file_url("", &gitlab, "abc", "myextension.toml"),
            "https://gitlab.com/api/v4/projects/g%2Fsub%2Fr/repository/files/myextension.toml/raw?ref=abc"
        );
        let bitbucket = repo("bitbucket.org", "o", "r", Forge::Bitbucket);
        assert_eq!(
            raw_file_url("", &bitbucket, "abc", "myextension.toml"),
            "https://bitbucket.org/o/r/raw/abc/myextension.toml"
        );
        assert_eq!(
            clone_url(Forge::Bitbucket, "", &bitbucket),
            "https://bitbucket.org/o/r.git"
        );
    }

    #[test]
    fn gitea_raw_files_use_the_api_endpoint() {
        let repo = RepoRef {
            host: "git.example.org".into(),
            owner: "o".into(),
            repo: "r".into(),
            tag: None,
            forge: Some(Forge::Gitea),
        };
        let commit = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            raw_file_url("", &repo, commit, "bin/my adapter.bin"),
            format!(
                "https://git.example.org/api/v1/repos/o/r/raw/bin/my%20adapter.bin?ref={commit}"
            )
        );
        assert_eq!(
            raw_file_url("", &repo, commit, "dir/sub/myextension.toml"),
            format!(
                "https://git.example.org/api/v1/repos/o/r/raw/dir/sub/myextension.toml?ref={commit}"
            )
        );
    }
}
