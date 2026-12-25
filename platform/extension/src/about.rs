//! What a repository says about itself, for its page in the Store: its stars, its releases with
//! their notes and downloads, and its readme. Only shown; nothing is installed from it.
use crate::forge::{self, Forge};
use crate::install::{Fetch, RepoRef};
use serde::Serialize;
use serde_json::Value;

/// How many releases are told of, and how much of one's notes and of the readme.
const RELEASES: usize = 30;
const NOTES: usize = 8 * 1024;
const README: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct About {
    pub stars: Option<u64>,
    /// Of every listed release together; none where the site does not count them.
    pub downloads: Option<u64>,
    /// Newest first.
    pub releases: Vec<Published>,
    /// Markdown, as it is written.
    pub readme: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Published {
    pub tag: String,
    pub published_at: String,
    pub prerelease: bool,
    /// Markdown, as it is written.
    pub notes: String,
}

fn cut(text: &str, most: usize) -> String {
    let mut end = most.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn json(fetch: &(impl Fetch + ?Sized), url: &str) -> Option<Value> {
    serde_json::from_slice(&fetch.bytes(url, 8 << 20).ok()?).ok()
}

fn plain(branch: &str) -> bool {
    let letter = |c: u8| c.is_ascii_alphanumeric() || b"._-/".contains(&c);
    (1..=100).contains(&branch.len()) && !branch.contains("..") && branch.bytes().all(letter)
}

/// Reads what there is; a part that does not answer is left out. `api` and `raw` are GitHub's.
pub fn read<F: Fetch + Sync + ?Sized>(fetch: &F, api: &str, raw: &str, repo: &RepoRef) -> About {
    let forge = Forge::from_host(&repo.host)
        .or_else(|| forge::detect(fetch, &repo.host, &repo.owner, &repo.repo).ok());
    let Some(forge) = forge else {
        return About::default();
    };
    let repo = &RepoRef {
        forge: Some(forge),
        ..repo.clone()
    };
    std::thread::scope(|scope| {
        let releases = scope.spawn(|| {
            let url = forge::release_list_url(forge, api, repo).ok()?;
            json(fetch, &url)
        });
        let facts = json(fetch, &forge::default_branch_url(forge, api, repo)).unwrap_or_default();
        let branch = match forge {
            Forge::Bitbucket => facts["mainbranch"]["name"].as_str(),
            _ => facts["default_branch"].as_str(),
        };
        // The site names its branch, so only a plain name goes into an address.
        let branch = branch.filter(|name| plain(name)).unwrap_or("HEAD");
        let url = forge::raw_file_url(raw, repo, branch, "README.md");
        let readme = fetch.bytes(&url, 4 << 20).ok();
        let releases = releases.join().ok().flatten().unwrap_or_default();
        let stars = ["stargazers_count", "stars_count", "star_count"];
        About {
            stars: stars.iter().find_map(|key| facts[key].as_u64()),
            readme: readme.map(|text| cut(&String::from_utf8_lossy(&text), README)),
            ..told(forge, &releases)
        }
    })
}

fn told(forge: Forge, list: &Value) -> About {
    let mut downloads = None;
    let mut releases = Vec::new();
    for value in list.as_array().into_iter().flatten() {
        let Some(release) = forge::release_from_value(forge, value) else {
            continue;
        };
        let assets = value["assets"].as_array().into_iter().flatten();
        for count in assets.filter_map(|asset| asset["download_count"].as_u64()) {
            downloads = Some(downloads.unwrap_or(0_u64).saturating_add(count));
        }
        let notes = value["body"].as_str().or(value["description"].as_str());
        releases.push(Published {
            tag: release.tag,
            published_at: release.published_at,
            prerelease: release.prerelease,
            notes: cut(notes.unwrap_or_default(), NOTES),
        });
    }
    releases.sort_by(|a, b| b.published_at.cmp(&a.published_at));
    releases.truncate(RELEASES);
    About {
        downloads,
        releases,
        ..About::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::parse_repo_url;
    use std::collections::HashMap;
    use std::path::Path;

    struct Site(HashMap<&'static str, Vec<u8>>);
    impl Fetch for Site {
        fn bytes(&self, url: &str, _: u64) -> anyhow::Result<Vec<u8>> {
            self.0
                .get(url)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("nothing at {url}"))
        }
        fn file(&self, _: &str, _: &Path, _: u64) -> anyhow::Result<()> {
            unreachable!()
        }
    }

    fn about(repo: &str, site: &[(&'static str, &str)]) -> About {
        let pages = site
            .iter()
            .map(|(url, text)| (*url, text.as_bytes().to_vec()));
        let site = Site(pages.collect());
        read(
            &site,
            "https://api",
            "https://raw",
            &parse_repo_url(repo).unwrap(),
        )
    }

    #[test]
    fn a_github_repository_tells_its_releases_stars_and_readme() {
        let list = r#"[
            {"tag_name":"v1","published_at":"2026-01-01","body":"First","assets":[{"name":"a","browser_download_url":"https://x/a","size":1,"download_count":5}]},
            {"tag_name":"v2","published_at":"2026-02-01","prerelease":true,"body":"Second","assets":[{"name":"b","browser_download_url":"https://x/b","size":1,"download_count":7}]},
            {"tag_name":"v3","published_at":"2026-03-01","draft":true,"assets":[]}]"#;
        let about = about(
            "https://github.com/o/r",
            &[
                ("https://api/repos/o/r/releases?per_page=100", list),
                (
                    "https://api/repos/o/r",
                    r#"{"default_branch":"dev","stargazers_count":9}"#,
                ),
                ("https://raw/o/r/dev/README.md", "# Readme"),
            ],
        );
        assert_eq!((about.stars, about.downloads), (Some(9), Some(12)));
        let tags: Vec<_> = about
            .releases
            .iter()
            .map(|r| (&*r.tag, &*r.notes))
            .collect();
        assert_eq!(tags, [("v2", "Second"), ("v1", "First")]);
        assert_eq!(about.readme.as_deref(), Some("# Readme"));
    }

    #[test]
    #[ignore = "asks a real repository"]
    fn a_real_repository_tells_about_itself() {
        let repo = std::env::var("MYGS_REPOSITORY").expect("set MYGS_REPOSITORY");
        let repo = parse_repo_url(&repo).unwrap();
        let (api, raw) = (
            "https://api.github.com",
            "https://raw.githubusercontent.com",
        );
        let about = read(&crate::install::Curl, api, raw, &repo);
        let first = about.releases.iter().find(|r| !r.prerelease);
        println!(
            "{:?} {:?} {}",
            about.stars,
            about.downloads,
            about.releases.len()
        );
        println!(
            "{:?} {:?}",
            first.map(|r| &r.tag),
            about.readme.map(|r| r.len())
        );
        assert!(!about.releases.is_empty());
    }

    #[test]
    fn a_site_that_does_not_answer_leaves_its_part_out() {
        let known = [
            ("https://codeberg.org/api/v1/version", "{}"),
            (
                "https://codeberg.org/api/v1/repos/o/r",
                r#"{"stars_count":3}"#,
            ),
        ];
        let about = about("https://codeberg.org/o/r", &known);
        let only = About {
            stars: Some(3),
            ..About::default()
        };
        assert_eq!(about, only);
        assert!(plain("release/4.x") && plain("main"));
        for bad in [
            "",
            "a[1-9999]",
            "a{b,c}",
            "../x",
            "a?b",
            "a#b",
            "a%2e",
            "a b",
        ] {
            assert!(!plain(bad), "{bad}");
        }
        assert_eq!(cut("añb", 2), "a", "never inside a letter");
    }
}
