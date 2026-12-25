//! What the owner agreed to: exactly one release, with its files. The host makes it from what
//! `prepare` read and compares it with a fresh `prepare` before anything is downloaded.
use crate::install::{Method, Source, Summary, parse_repo_url, repo_identity};
use crate::recomp_changes::file_hash;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A release package by its name and published checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgreedFile {
    pub name: String,
    pub sha256: String,
}

/// One release, as the owner was shown it. Apps keep it and send it back as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreed {
    /// `host/owner/name`, lower case.
    pub repository: String,
    /// `None` for a build of the default branch.
    pub tag: Option<String>,
    pub commit: String,
    /// `release`, `recomp` or `source`.
    pub method: String,
    pub prerelease: bool,
    /// The package; `None` for a build from source.
    pub file: Option<AgreedFile>,
    /// For a recomp: the hash of the launcher file whose programs were shown, or are those of
    /// the installed version. `None` in an offer that starts other programs: its install asks.
    pub launcher: Option<String>,
}

/// The release is not the one that was agreed to.
#[derive(Debug)]
pub struct ReleaseChanged;

impl std::fmt::Display for ReleaseChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The repository changed since it was inspected. Inspect it again.")
    }
}

impl std::error::Error for ReleaseChanged {}

impl Agreed {
    /// What an app or a job kept; `None` when it is missing or cannot be read.
    pub fn read(value: &Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }

    /// Refuse any difference with the release about to be installed. One is none: it was shown
    /// as a test release and is a stable one now. `update` says that a version of the same
    /// project is installed; only then may a recomp come without the launcher file.
    pub fn check(&self, summary: &Summary, update: bool) -> Result<()> {
        let mut now = summary.agreed();
        if let Some(now) = &mut now {
            now.prerelease |= self.prerelease;
            now.launcher.take_if(|_| update && self.launcher.is_none());
        }
        ensure!(now.as_ref() == Some(self), ReleaseChanged);
        Ok(())
    }
}

impl Summary {
    /// What the owner agrees to by installing this. `None` for a folder on this machine.
    pub fn agreed(&self) -> Option<Agreed> {
        let launcher = match &self.method {
            Method::Local { .. } => return None,
            Method::Recomp { file, .. } => Some(file_hash(file)),
            _ => None,
        };
        Some(Agreed {
            repository: repo_identity(&self.repo),
            tag: self.release_tag().map(str::to_owned),
            commit: self.commit.clone(),
            method: self.method.kind().into(),
            prerelease: self.prerelease,
            file: self.method.file(),
            launcher,
        })
    }

    /// The tag of the release this is of, or the ref its address named; none for a build of the
    /// default branch.
    pub fn release_tag(&self) -> Option<&str> {
        self.tag.as_deref().or(self.repo.tag.as_deref())
    }
}

impl Method {
    /// The word for it in a summary and in `.source.json`.
    pub fn kind(&self) -> &'static str {
        match self {
            Method::Release { .. } => "release",
            Method::Source { .. } => "source",
            Method::Local { .. } => "local",
            Method::Recomp { .. } => "recomp",
        }
    }

    pub(crate) fn file(&self) -> Option<AgreedFile> {
        let (name, sha256) = match self {
            Method::Release { name, sha256, .. } => (name, sha256),
            Method::Recomp { asset, sha256, .. } => (&asset.name, sha256),
            Method::Source { .. } | Method::Local { .. } => return None,
        };
        Some(AgreedFile {
            name: name.clone(),
            sha256: sha256.clone(),
        })
    }
}

impl Source {
    /// Whether a copy on this machine is the release agreed to: the same commit, method and
    /// package. A record from before the package was kept names only the commit.
    pub fn is(&self, agreed: &Agreed) -> bool {
        parse_repo_url(&self.url).is_ok_and(|repo| repo_identity(&repo) == agreed.repository)
            && self.commit == agreed.commit
            && (self.method.is_empty() || self.method == agreed.method)
            && (self.file.is_none() || self.file == agreed.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;
    use serde_json::json;

    fn summary() -> Summary {
        let assets = crate::forge::release_assets(
            crate::forge::Forge::GitHub,
            &json!({"assets": [{"name": "a.zip", "browser_download_url": "https://a/a.zip"}]}),
        );
        Summary {
            repo: parse_repo_url("https://github.com/O/A").unwrap(),
            commit: "c".into(),
            manifest: Manifest::parse(
                "id = \"a\"\nname = \"A\"\nversion = \"1\"\nlicense = \"MIT\"\nprotocol = 3\n\
                 roles = [\"launcher\"]\nrecomp = true\n\
                 [assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n\
                 [[channels]]\nid = \"stable\"\nname = \"Stable\"\ndefault = true\n",
            )
            .unwrap(),
            method: Method::Recomp {
                asset: assets[0].clone(),
                sha256: "s".into(),
                tag: "1".into(),
                file: b"{}".to_vec(),
            },
            prerelease: false,
            published_at: String::new(),
            tag: Some("1".into()),
            recomp_programs: None,
        }
    }

    /// Every field counts; the one exception is a test release that was made stable.
    #[test]
    fn only_a_test_release_made_stable_may_differ() {
        let agreed = summary().agreed().unwrap();
        assert_eq!(agreed.repository, "github.com/o/a");
        agreed.check(&summary(), false).unwrap();
        let shown = json!(agreed);
        assert_eq!(shown.as_object().unwrap().len(), 7);
        for (field, other, fine) in [
            ("repository", json!("github.com/o/b"), false),
            ("tag", json!("2"), false),
            ("tag", json!(null), false),
            ("commit", json!("d"), false),
            ("method", json!("release"), false),
            ("prerelease", json!(true), true),
            ("file", json!(null), false),
            ("file", json!({"name": "b.zip", "sha256": "s"}), false),
            ("file", json!({"name": "a.zip", "sha256": "t"}), false),
            ("launcher", json!("0"), false),
            ("launcher", json!(null), false),
        ] {
            let mut shown = shown.clone();
            shown[field] = other;
            let shown = Agreed::read(&shown).unwrap();
            assert_eq!(shown.check(&summary(), false).is_ok(), fine, "{shown:?}");
            // An update may leave out the launcher file, and nothing else.
            let update = fine || shown.launcher.is_none();
            assert_eq!(shown.check(&summary(), true).is_ok(), update, "{shown:?}");
        }
        // The other way round: shown as a stable release, a test release now.
        let mut test = summary();
        test.prerelease = true;
        let refused = agreed.check(&test, true).unwrap_err();
        assert!(refused.is::<ReleaseChanged>());
        // Made stable, but with another package.
        let mut shown = agreed;
        shown.prerelease = true;
        shown.file.as_mut().unwrap().sha256 = "t".into();
        assert!(shown.check(&summary(), true).is_err());
        for broken in [json!(null), json!("x"), json!({}), json!({"commit": "c"})] {
            assert_eq!(Agreed::read(&broken), None);
        }
    }

    #[test]
    fn a_kept_copy_is_compared_by_commit_and_package() {
        let agreed = summary().agreed().unwrap();
        let record = json!({"url": "https://github.com/o/a", "owner": "o", "repo": "a",
            "commit": "c", "method": "recomp", "version": "1", "file": agreed.file});
        let is = |field: &str, value: Value| {
            let mut record = record.clone();
            record[field] = value;
            serde_json::from_value::<Source>(record)
                .unwrap()
                .is(&agreed)
        };
        assert!(is("commit", json!("c")) && is("file", json!(null)) && is("method", json!("")));
        // A source build of the commit has no package either.
        let mut built = record.clone();
        (built["method"], built["file"]) = (json!("source"), json!(null));
        assert!(!serde_json::from_value::<Source>(built).unwrap().is(&agreed));
        assert!(!is("commit", json!("d")) && !is("commit", json!("")));
        assert!(!is("file", json!({"name": "a.zip", "sha256": "t"})));
        assert!(!is("url", json!("https://github.com/o/b")));
    }
}
