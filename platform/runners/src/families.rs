//! Proton families as data: `families.toml` describes every
//! family; nothing in the engine names one. A Proton folder no family claims is unknown:
//! selectable as an installed tool, never followed, updated or swept.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::OnceLock};

const DATA: &str = include_str!("../families.toml");
/// Family ids that are not managed families: Valve's own or an unknown Proton, and Wine.
pub const OTHER_FAMILIES: [&str; 3] = ["proton", "wine", "wine-ge"];

/// What extraction does with a symbolic link that points outside the tool's folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OutsideLinks {
    /// The archive is refused.
    #[default]
    Refuse,
    /// The link is left out and logged; the rest of the archive is extracted.
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Checksum {
    /// The GitHub digest, else `<asset>.sha512sum`.
    Sha512sum,
    /// The GitHub digest only.
    Digest,
}

/// One Proton family (see `families.toml` for each field). Clients read the list from
/// `compatibility.runners`, in the file's field names.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Family {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub repo: String,
    pub tag_prefix: String,
    pub series_numbers: usize,
    pub archive: String,
    pub checksum: Checksum,
    pub folder_markers: Vec<String>,
    pub skip_prereleases: bool,
    pub automatic: bool,
    /// The family the default for new games follows on a fresh install.
    #[serde(default)]
    pub default: bool,
    pub version_label: String,
    #[serde(default)]
    pub label_drop_suffix: Option<String>,
    pub assets: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub outside_links: OutsideLinks,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    family: Vec<Family>,
}

fn safe(value: &str) -> bool {
    !value.is_empty()
        && value.len() < 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn glob(pattern: &str, name: &str) -> bool {
    pattern.split_once('*').is_some_and(|(start, end)| {
        name.len() >= start.len() + end.len() && name.starts_with(start) && name.ends_with(end)
    })
}

/// Parses and checks a families file; the shipped one is checked by a test and at first use.
pub fn parse(text: &str) -> Result<Vec<Family>> {
    let file: File = toml::from_str(text).context("Invalid Proton families file")?;
    ensure!(file.version == 1, "Unsupported Proton families version");
    let families = file.family;
    ensure!(
        families.iter().filter(|f| f.automatic).count() == 1,
        "Exactly one Proton family is Automatic"
    );
    ensure!(
        families.iter().filter(|f| f.default).count() == 1,
        "Exactly one Proton family is the default"
    );
    for (i, f) in families.iter().enumerate() {
        ensure!(
            safe(&f.kind) && safe(&f.id) && !f.name.trim().is_empty(),
            "Invalid Proton family identity"
        );
        ensure!(
            !OTHER_FAMILIES.contains(&f.id.as_str())
                && !["legendary", "wine", "umu", "dxvk", "vkd3d"].contains(&f.kind.as_str())
                && !crate::support_runtime::is_support_kind(&f.kind),
            "A Proton family reuses a reserved name"
        );
        ensure!(
            families[..i]
                .iter()
                .all(|other| other.kind != f.kind && other.id != f.id),
            "Proton families repeat a kind or id"
        );
        ensure!(
            f.repo
                .split_once('/')
                .is_some_and(|(owner, name)| safe(owner) && safe(name)),
            "Invalid Proton family repository"
        );
        ensure!(
            safe(&f.tag_prefix) && matches!(f.series_numbers, 2 | 3),
            "Invalid Proton family version format"
        );
        ensure!(
            matches!(f.archive.as_str(), "tar.gz" | "tar.xz"),
            "Unsupported Proton family archive"
        );
        ensure!(
            !f.assets.is_empty()
                && f.assets.iter().all(|(level, patterns)| {
                    matches!(level.as_str(), "x86_64" | "x86_64_v3" | "aarch64")
                        && !patterns.is_empty()
                        && patterns.iter().all(|p| {
                            p.matches('*').count() == 1 && p.ends_with(&format!(".{}", f.archive))
                        })
                }),
            "Invalid Proton family asset patterns"
        );
        ensure!(
            !f.folder_markers.is_empty()
                && f.folder_markers
                    .iter()
                    .all(|m| safe(m) && *m == m.to_ascii_lowercase()),
            "Invalid Proton family folder markers"
        );
        ensure!(
            matches!(f.version_label.as_str(), "{tag}" | "{name} {rest}"),
            "Invalid Proton family version label"
        );
        // An installed folder is `<kind>-<tag>`: it must read back as this family.
        let folder = format!("{}-{}", f.kind, f.tag_prefix);
        ensure!(
            claim(&families, &folder).is_some_and(|owner| owner.id == f.id),
            "A Proton family does not recognise its own folders"
        );
    }
    Ok(families)
}

fn claim<'a>(families: &'a [Family], text: &str) -> Option<&'a Family> {
    // Nearest folder first. The tool's folder (or a version name) by its markers; the folder
    // above it only as an installed `<kind>-<tag>` folder, never a parent the owner named.
    let parts: Vec<String> = text
        .rsplit('/')
        .take(3)
        .map(str::to_ascii_lowercase)
        .collect();
    parts.iter().enumerate().find_map(|(depth, part)| {
        families.iter().find(|f| {
            if depth < 2 {
                f.folder_markers
                    .iter()
                    .any(|m| part.starts_with(m.as_str()))
            } else {
                part.starts_with(&format!("{}-{}", f.kind, f.tag_prefix).to_ascii_lowercase())
            }
        })
    })
}

/// Whether two saved family ids can name one Proton at one path: equal, or one is an unknown
/// Proton (`proton`) and the other a family. A pin or environment saved before the families
/// file claimed its folder keeps `proton`; the path, not the family, identifies it.
pub(crate) fn same_family(a: &str, b: &str) -> bool {
    a == b
        || (a == "proton" && family_by_id(b).is_some())
        || (b == "proton" && family_by_id(a).is_some())
}

/// Every Proton family, in the file's order.
pub fn families() -> &'static [Family] {
    static FAMILIES: OnceLock<Vec<Family>> = OnceLock::new();
    FAMILIES.get_or_init(|| parse(DATA).expect("families.toml is checked by its tests"))
}
/// The family by its id as kept in settings and game records (`ge-proton`).
pub fn family_by_id(id: &str) -> Option<&'static Family> {
    families().iter().find(|f| f.id == id)
}
/// The family by its runtime kind (`proton`).
pub fn family_for_kind(kind: &str) -> Option<&'static Family> {
    families().iter().find(|f| f.kind == kind)
}
/// The family a runner path or version name belongs to; None is an unknown Proton.
pub fn family_for_folder(text: &str) -> Option<&'static Family> {
    claim(families(), text)
}
/// The family Automatic follows.
pub fn automatic_family() -> &'static Family {
    families()
        .iter()
        .find(|f| f.automatic)
        .expect("one family is Automatic")
}
/// The family a fresh install's default follows.
pub fn default_family() -> &'static Family {
    families()
        .iter()
        .find(|f| f.default)
        .expect("one family is the default")
}
/// The name the owner reads for a release version or runner path's version.
pub fn display_name(version: &str) -> String {
    family_for_folder(version).map_or_else(|| version.to_owned(), |f| f.label(version))
}

impl Family {
    pub fn label(&self, version: &str) -> String {
        if self.version_label == "{tag}" {
            return version.to_owned();
        }
        let rest = version.strip_prefix(&self.tag_prefix).unwrap_or(version);
        let rest = self
            .label_drop_suffix
            .as_deref()
            .and_then(|suffix| rest.strip_suffix(suffix))
            .unwrap_or(rest);
        format!("{} {rest}", self.name)
    }
    /// `(series, build)` of a version name or path of this family.
    pub(crate) fn series(&self, text: &str) -> Option<(u64, u64)> {
        let (_, rest) = text.rsplit_once(&self.tag_prefix)?;
        let numbers: Vec<u64> = rest
            .split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .take(self.series_numbers)
            .map(|part| part.parse().ok())
            .collect::<Option<_>>()?;
        match numbers[..] {
            [major, build] => Some((major, build)),
            [major, minor, build] => Some((major.checked_mul(1000)?.checked_add(minor)?, build)),
            _ => None,
        }
    }
    /// The version in an installed folder's name, `<kind>-<tag>`.
    pub(crate) fn folder_version(&self, name: &str) -> Option<String> {
        name.strip_prefix(&format!("{}-", self.kind))
            .filter(|version| version.starts_with(&self.tag_prefix))
            .map(str::to_owned)
    }
    /// The asset for one release: the CPU's own level first, then plain x86_64. When
    /// patterns of two levels match one asset, the longer pattern's level owns it, so an
    /// unsuffixed pattern does not take another CPU's suffixed build.
    pub(crate) fn asset<'a>(&self, names: &[&'a str], level: &str) -> Option<&'a str> {
        let levels: &[&str] = if level == "x86_64_v3" {
            &["x86_64_v3", "x86_64"]
        } else {
            &[level]
        };
        let owned_elsewhere = |level: &str, pattern: &str, name: &str| {
            self.assets.iter().any(|(other, patterns)| {
                other != level
                    && patterns
                        .iter()
                        .any(|p| p.len() > pattern.len() && glob(p, name))
            })
        };
        levels.iter().find_map(|level| {
            self.assets.get(*level)?.iter().find_map(|pattern| {
                names
                    .iter()
                    .copied()
                    .find(|name| glob(pattern, name) && !owned_elsewhere(level, pattern, name))
            })
        })
    }
}

/// The `compatibility.default_runtime` setting value for a config: `latest:<family id>`
/// (newest of a family) or a runner path. There is no Automatic.
pub fn default_runtime_value(config: &crate::CompatibilityConfig) -> String {
    match config.version.as_str() {
        "latest" => format!("latest:{}", config.family),
        version => version.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ProtonState, Runner, RunnerKind, parse_releases, plan_move, tool_jobs::automatic_kinds,
        tool_moves::version_name,
    };
    use serde_json::Value;
    use std::{collections::BTreeSet, path::Path};

    fn fixture(name: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }
    fn picked(kind: &str, list: &Value, level: &str) -> Vec<(String, String)> {
        parse_releases(kind, list, level)
            .unwrap()
            .into_iter()
            .map(|release| {
                assert!(release.digest.is_some() && release.checksum_url.is_some());
                let stem = release.name.rsplit_once(".tar").unwrap().0;
                assert!(
                    release
                        .checksum_url
                        .unwrap()
                        .ends_with(&format!("/{stem}.sha512sum"))
                );
                (release.version, release.name)
            })
            .collect()
    }

    #[test]
    fn the_shipped_families_load_and_one_is_automatic() {
        let ids: Vec<&str> = families().iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["ge-proton", "proton-cachyos", "proton-wineland"]);
        assert_eq!(automatic_family().id, "ge-proton");
        assert_eq!(default_family().id, "proton-wineland");
        for family in families() {
            assert_eq!(family_by_id(&family.id).unwrap().kind, family.kind);
            assert_eq!(family_for_kind(&family.kind).unwrap().id, family.id);
            assert!(crate::is_proton_kind(&family.kind));
        }
        assert!(!crate::is_proton_kind("wine") && family_by_id("proton").is_none());
    }

    #[test]
    fn a_broken_families_file_is_refused() {
        let good = DATA.to_owned();
        for broken in [
            good.replace("automatic = false", "automatic = true"),
            good.replace("default = true", "default = false"),
            good.replace(
                "\"GE-Proton*-x86_64.tar.gz\"",
                "\"GE-Proton-x86_64.tar.gz\"",
            ),
            good.replace("[\"proton-wineland\", \"wineland-\"]", "[\"wineland-\"]"),
            good.replace("id = \"proton-wineland\"", "id = \"proton-cachyos\""),
            good.replace("id = \"proton-wineland\"", "id = \"wine\""),
            good.replace("archive = \"tar.gz\"", "archive = \"zip\""),
            good.replace("version = 1", "version = 2"),
            good.replace("series_numbers = 2", "series_numbers = 2\nextra = 1"),
        ] {
            assert_ne!(broken, good);
            assert!(parse(&broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn ge_proton_offers_the_cpu_build_with_its_checksum_file() {
        let list = fixture("ge-proton-releases.json");
        let x86 = picked("proton", &list, "x86_64");
        assert_eq!(
            x86.iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>(),
            [
                "GE-Proton11-16-x86_64.tar.gz",
                "GE-Proton11-15-x86_64.tar.gz",
                // Before GE-Proton11-4 the x86_64 build has no suffix.
                "GE-Proton11-3.tar.gz",
                "GE-Proton10-34.tar.gz"
            ]
        );
        // No v3 build is published: a v3 CPU takes the plain one.
        assert_eq!(picked("proton", &list, "x86_64_v3"), x86);
        assert_eq!(
            picked("proton", &list, "aarch64")
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>(),
            [
                "GE-Proton11-16-aarch64.tar.gz",
                "GE-Proton11-15-aarch64.tar.gz",
                "GE-Proton11-3-aarch64.tar.gz"
            ]
        );
    }

    #[test]
    fn proton_wineland_offers_v3_or_x86_64_and_never_wow64() {
        let list = fixture("proton-wineland-releases.json");
        let v3 = picked("proton-wineland", &list, "x86_64_v3");
        assert_eq!(v3.len(), 3);
        assert_eq!(
            v3[0],
            (
                "wineland-11.0-20261127".into(),
                "proton-wineland-11.0-20261127-x86_64_v3.tar.xz".into()
            )
        );
        let plain = picked("proton-wineland", &list, "x86_64");
        assert_eq!(plain[0].1, "proton-wineland-11.0-20261127-x86_64.tar.xz");
        assert!(
            v3.iter()
                .chain(&plain)
                .all(|(_, name)| !name.contains("wow64"))
        );
        assert!(picked("proton-wineland", &list, "aarch64").is_empty());
        // Another family's list never yields this family's releases.
        assert!(picked("proton-cachyos", &list, "x86_64").is_empty());
    }

    #[test]
    fn folders_and_versions_read_back_as_their_family() {
        for (text, family, version, label) in [
            (
                "/r/proton-GE-Proton10-25/proton",
                "ge-proton",
                "GE-Proton10-25",
                "GE-Proton10-25",
            ),
            (
                "/home/compatibilitytools.d/GE-Proton10-25/proton",
                "ge-proton",
                "GE-Proton10-25",
                "GE-Proton10-25",
            ),
            (
                "/r/proton-cachyos-cachyos-11.0-20261015-slr/proton-cachyos-11.0-20261015-slr-x86_64/proton",
                "proton-cachyos",
                "cachyos-11.0-20261015-slr",
                "Proton-CachyOS 11.0-20261015",
            ),
            (
                "/r/proton-wineland-wineland-11.0-20261127/proton-wineland-11.0-20261127-x86_64_v3/proton",
                "proton-wineland",
                "wineland-11.0-20261127",
                "Proton-Wineland 11.0-20261127",
            ),
        ] {
            assert_eq!(family_for_folder(text).unwrap().id, family, "{text}");
            assert_eq!(version_name(Path::new(text)), version);
            assert_eq!(display_name(version), label);
        }
        // A parent folder the owner named does not decide the family.
        assert!(family_for_folder("/home/ge-proton-games/a/b/Proton 9.0/proton").is_none());
        assert!(family_for_folder("/home/cachyos-builds/Proton 9.0/proton").is_none());
        // The nearest folder decides, whatever the file's family order.
        assert_eq!(
            family_for_folder("/r/proton-GE-Proton10-25/proton-cachyos-11.0-x86_64/proton")
                .unwrap()
                .id,
            "proton-cachyos"
        );
        assert!(same_family("proton", "proton-wineland") && same_family("ge-proton", "proton"));
        assert!(!same_family("ge-proton", "proton-wineland") && !same_family("proton", "wine"));
    }

    #[test]
    fn an_unknown_proton_is_never_followed_updated_or_moved() {
        let unknown = "/home/compatibilitytools.d/Proton-Mystery 3/proton";
        assert!(family_for_folder(unknown).is_none());
        assert_eq!(version_name(Path::new(unknown)), "Proton-Mystery 3");
        assert_eq!(display_name("Proton-Mystery 3"), "Proton-Mystery 3");
        let state = ProtonState {
            current: unknown.into(),
            ..Default::default()
        };
        assert!(!crate::GameSettings::follows(
            &state,
            Some(automatic_family())
        ));
        let newest = Runner {
            name: "GE-Proton10-26".into(),
            path: "/r/proton-GE-Proton10-26/proton".into(),
            kind: RunnerKind::Proton,
            family: "ge-proton".into(),
            version: "GE-Proton10-26".into(),
            managed: true,
            id: None,
        };
        assert_eq!(
            plan_move(&state, &newest, u64::MAX, 0),
            crate::MovePlan::Stay
        );
        // Updates: only the default's family; an installed family is a pin.
        let installed = BTreeSet::from(["proton-wineland".to_owned(), "proton-mystery".to_owned()]);
        assert_eq!(
            automatic_kinds(false, &installed, &BTreeSet::new()),
            BTreeSet::new()
        );
        assert!(!crate::is_proton_kind("proton-mystery"));
    }
}
