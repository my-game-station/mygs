//! The owner's yes for a recomp whose own file differs from the confirmed one: which exact file
//! was asked about, for which release. `mygs_extension::recomp_changes` makes the list.
use super::Shared;
use mygs_extension::agreed::Agreed;
use mygs_extension::install::{RecompFileChanged, Summary, repo_identity};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// One file of one release the owner was asked about. A yes counts for nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Asked {
    pub agreed: Agreed,
    pub file: String,
}

impl Asked {
    pub fn new(summary: &Summary, file: &str) -> Option<Self> {
        Some(Self {
            agreed: summary.agreed()?,
            file: file.into(),
        })
    }
}

/// What direct installs asked since the host started.
pub(super) type AskedRecomps = std::sync::Mutex<Vec<Asked>>;

const MAX_ASKED: usize = 64;

/// The request's `accept_file`, `None` without one. A value that is no hash is refused.
pub(super) fn accept_file(request: &Map<String, Value>) -> Result<Option<&str>, &'static str> {
    let Some(value) = request.get("accept_file") else {
        return Ok(None);
    };
    value
        .as_str()
        .filter(|hash| {
            hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .map(Some)
        .ok_or("Invalid request.")
}

/// `file` when a direct install asked about it for exactly this release.
pub(super) fn accepted(shared: &Shared, summary: &Summary, file: Option<&str>) -> Option<String> {
    let asked = Asked::new(summary, file?)?;
    let known = shared.asked_recomps.lock().unwrap().contains(&asked);
    known.then_some(asked.file)
}

/// Remember what a direct install asks.
pub(super) fn remember(shared: &Shared, summary: &Summary, error: &anyhow::Error) {
    let Some(asked) = asked(summary, error) else {
        return;
    };
    let mut known = shared.asked_recomps.lock().unwrap();
    known.retain(|other| *other != asked);
    if known.len() >= MAX_ASKED {
        known.remove(0);
    }
    known.push(asked);
}

/// An install is done, so the next one asks again.
pub(super) fn forget(shared: &Shared, summary: &Summary) {
    let repository = repo_identity(&summary.repo);
    let mut known = shared.asked_recomps.lock().unwrap();
    known.retain(|other| other.agreed.repository != repository);
}

fn asked(summary: &Summary, error: &anyhow::Error) -> Option<Asked> {
    let refused = error.downcast_ref::<RecompFileChanged>()?;
    Asked::new(summary, &refused.changes.as_ref()?.file)
}

/// The changes a refused install lists.
pub(super) fn changes(error: &anyhow::Error) -> Option<Value> {
    let refused = error.downcast_ref::<RecompFileChanged>()?;
    refused.changes.as_ref().map(|changes| json!(changes))
}

/// What a job keeps while it waits for the answer.
pub(super) fn question(summary: &Summary, error: &anyhow::Error) -> Option<Value> {
    Some(json!({"asked": asked(summary, error)?, "changes": changes(error)?}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_extension::install::{Method, parse_repo_url};

    /// A yes that is right in all but one point is for something else.
    #[test]
    fn a_yes_is_for_one_file_of_one_release() {
        let summary = |url: &str, tag: &str, commit: &str, sha256: &str| {
            let asset = json!({"name": "a.zip", "browser_download_url": "https://a/a.zip"});
            let release = json!({"assets": [asset]});
            let assets = mygs_extension::forge::release_assets(
                mygs_extension::forge::Forge::GitHub,
                &release,
            );
            Summary {
                repo: parse_repo_url(url).unwrap(),
                commit: commit.into(),
                manifest: mygs_extension::manifest::Manifest::parse(
                    "id = \"a\"\nname = \"A\"\nversion = \"1\"\nlicense = \"MIT\"\n\
                     protocol = 3\nroles = [\"launcher\"]\nrecomp = true\n\
                     [assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n\
                     [[channels]]\nid = \"stable\"\nname = \"Stable\"\ndefault = true\n",
                )
                .unwrap(),
                method: Method::Recomp {
                    asset: assets[0].clone(),
                    sha256: sha256.into(),
                    tag: tag.into(),
                    file: Vec::new(),
                },
                prerelease: false,
                published_at: String::new(),
                tag: Some(tag.into()),
                recomp_programs: None,
            }
        };
        let (url, tag, commit, sum) = ("https://github.com/o/a", "1", "c", "s");
        let asked = Asked::new(&summary(url, tag, commit, sum), "f").unwrap();
        let same = summary("https://github.com/O/A", tag, commit, sum);
        assert_eq!(Asked::new(&same, "f").unwrap(), asked);
        for (other, file) in [
            (summary("https://github.com/o/b", tag, commit, sum), "f"),
            (summary("https://gitlab.com/o/a", tag, commit, sum), "f"),
            (summary(url, "2", commit, sum), "f"),
            (summary(url, tag, "d", sum), "f"),
            (summary(url, tag, commit, "t"), "f"),
            (summary(url, tag, commit, sum), "g"),
        ] {
            assert_ne!(Asked::new(&other, file).unwrap(), asked);
        }
    }
}
