//! `myextension.toml`: what an extension is and how it installs.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// The manifest's file name. Packages must use it.
pub const FILE: &str = "myextension.toml";

/// What an extension does for MyGS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Emulator,
    Launcher,
    Store,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub license: String,
    pub protocol: u32,
    /// Raw strings; [`Manifest::roles`] gives the known ones.
    #[serde(default)]
    pub roles: Vec<String>,
    /// A recomp extension has no adapter program; the host answers it as a built-in.
    #[serde(default)]
    pub recomp: bool,
    #[serde(default)]
    pub adapter: String,
    pub assets: Assets,
    #[serde(default)]
    pub install: Install,
    /// `[[channels]]`: the update channels the emulator publishes, in order. None declared
    /// means one implicit Stable channel of full releases (see [`Manifest::channel_list`]).
    #[serde(default)]
    pub channels: Vec<ManifestChannel>,
    /// The folder its games install into inside a game location; absent means the id
    /// (see [`Manifest::games_folder`]).
    #[serde(default)]
    pub games_folder: Option<String>,
    /// Shared Windows environments this extension owns (protocol 3); MyGS creates
    /// `ext-<id>-<key>` once and never deletes it.
    #[serde(default)]
    pub environments: Vec<String>,
    /// Keys this host does not know, kept to be reported.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

/// At most this many `environments`.
pub const MAX_ENVIRONMENTS: usize = 4;

/// One `[[channels]]` entry.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ManifestChannel {
    /// `[a-z0-9-]`, 1 to 32 characters, unique.
    pub id: String,
    /// What the app shows, 1 to 32 characters.
    pub name: String,
    /// A regular expression on the release tag; absent takes any tag.
    #[serde(default)]
    pub tag: Option<String>,
    /// When set, GitHub's pre-release flag must equal it.
    #[serde(default)]
    pub prerelease: Option<bool>,
    /// The channel followed unless the owner chooses another; the first when none is.
    #[serde(default)]
    pub default: bool,
    /// Keys this host does not know, kept to be reported.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

/// At most this many `[[channels]]`.
pub const MAX_CHANNELS: usize = 8;

/// A channel id: `[a-z0-9-]`, 1 to 32 characters.
pub fn valid_channel_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// A games folder name: one folder of at most 64 characters, no `/`, `\\`, NUL or control
/// character, not `.` or `..`, and no leading or trailing space or dot.
pub fn valid_games_folder(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
        && !name.starts_with([' ', '.'])
        && !name.ends_with([' ', '.'])
}

/// The compiled tag rule of a channel.
pub fn channel_tag_regex(tag: &str) -> Result<regex::Regex> {
    ensure!(tag.len() <= 256, "tag rule longer than 256 characters");
    Ok(regex::RegexBuilder::new(tag).size_limit(1 << 20).build()?)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Assets {
    pub icon: String,
    pub logo: String,
    pub badge: String,
    pub background: Option<String>,
    /// Keys this host does not know, kept to be reported.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Install {
    pub release: Option<Release>,
    pub source: Option<Source>,
    /// Keys this host does not know, kept to be reported.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub asset: String,
    pub sha256_asset: String,
    /// Keys this host does not know, kept to be reported.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub submodules: bool,
    pub build: Vec<Vec<String>>,
    pub stage: Vec<Vec<String>>,
    /// Keys this host does not know, kept to be reported.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        ensure!(text.len() <= 64 * 1024, "manifest larger than 64 KiB");
        let m: Manifest = toml::from_str(text).context("invalid myextension.toml")?;
        m.validate()?;
        Ok(m)
    }

    /// The known roles, sorted and unique; unknown role strings are left out.
    pub fn roles(&self) -> Vec<Role> {
        let mut v: Vec<Role> = self
            .roles
            .iter()
            .filter_map(|r| crate::protocol::parse_role(r))
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// The folder its games install into inside a game location: `games_folder`, else the id.
    pub fn games_folder(&self) -> &str {
        self.games_folder.as_deref().unwrap_or(&self.id)
    }

    /// Whether `key` is one of its `environments`.
    pub fn declares_environment(&self, key: &str) -> bool {
        self.environments.iter().any(|k| k == key)
    }

    /// Whether this host speaks the manifest's protocol.
    pub fn usable(&self) -> bool {
        crate::protocol::supported(self.protocol)
    }

    /// Dotted names (`assets.banner`, `channels[1].colour`) of every unknown key, sorted.
    pub fn unknown_keys(&self) -> Vec<String> {
        let mut v: Vec<String> = self.unknown.keys().cloned().collect();
        let mut sub = |prefix: &str, m: &BTreeMap<String, toml::Value>| {
            v.extend(m.keys().map(|k| format!("{prefix}.{k}")))
        };
        sub("assets", &self.assets.unknown);
        sub("install", &self.install.unknown);
        if let Some(r) = &self.install.release {
            sub("install.release", &r.unknown);
        }
        if let Some(s) = &self.install.source {
            sub("install.source", &s.unknown);
        }
        for (i, c) in self.channels.iter().enumerate() {
            sub(&format!("channels[{i}]"), &c.unknown);
        }
        v.sort();
        v
    }

    fn validate_environments(&self) -> Result<()> {
        use crate::protocol::key_like;
        ensure!(
            self.protocol >= 3 || self.environments.is_empty(),
            "environments need protocol 3"
        );
        ensure!(
            self.environments.len() <= MAX_ENVIRONMENTS,
            "more than {MAX_ENVIRONMENTS} environments"
        );
        let mut seen = std::collections::HashSet::new();
        for k in &self.environments {
            ensure!(key_like(k, 32, b"-"), "invalid environment key {k:?}");
            ensure!(seen.insert(k.as_str()), "duplicate environment {k:?}");
        }
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        ensure!(valid_id(&self.id), "invalid extension id");
        ensure!(
            !self.name.trim().is_empty() && self.name.chars().count() <= 64,
            "invalid name"
        );
        ensure!(valid_version(&self.version), "invalid version");
        ensure!(!self.license.trim().is_empty(), "license required");
        ensure!(
            self.protocol == 1 || crate::protocol::supported(self.protocol),
            "unsupported protocol {}",
            self.protocol
        );
        if self.protocol >= 2 {
            let mut seen = std::collections::HashSet::new();
            ensure!(
                self.roles.iter().all(|r| seen.insert(r.as_str())),
                "duplicate role"
            );
            ensure!(
                !self.roles().is_empty(),
                "manifest needs at least one known role"
            );
            ensure!(
                self.protocol >= 3 || !self.roles().contains(&Role::Store),
                "the store type needs protocol 3"
            );
            // A store id starts with a letter (the store contract's `StoreId`).
            ensure!(
                !self.roles().contains(&Role::Store)
                    || self.id.starts_with(|c: char| c.is_ascii_lowercase()),
                "a store extension's id starts with a letter"
            );
        }
        self.validate_environments()?;
        if let Some(folder) = &self.games_folder {
            ensure!(
                valid_games_folder(folder),
                "invalid games_folder {folder:?}"
            );
        }
        if self.recomp {
            ensure!(
                self.adapter.is_empty(),
                "a recomp manifest has no adapter program"
            );
            ensure!(self.protocol == 3, "a recomp needs protocol 3");
        } else {
            safe_relative(&self.adapter).context("adapter path")?;
            ensure!(
                self.install.release.is_some() || self.install.source.is_some(),
                "manifest needs [install.release] or [install.source]"
            );
        }
        image(&self.assets.icon, false).context("icon")?;
        image(&self.assets.logo, false).context("logo")?;
        image(&self.assets.badge, true).context("badge")?;
        if let Some(b) = &self.assets.background {
            image(b, false).context("background")?;
        }
        if let Some(r) = &self.install.release {
            let asset = expand(
                &r.asset,
                &[("version", self.version.as_str()), ("arch", "x86_64")],
            )?;
            file_name(&asset).context("asset")?;
            let sum = expand(
                &r.sha256_asset,
                &[
                    ("version", self.version.as_str()),
                    ("arch", "x86_64"),
                    ("asset", asset.as_str()),
                ],
            )?;
            file_name(&sum).context("sha256_asset")?;
        }
        self.validate_channels()?;
        if let Some(s) = &self.install.source {
            ensure!(
                !s.build.is_empty() && !s.stage.is_empty(),
                "source needs build and stage"
            );
            for d in &s.depends {
                ensure!(valid_tool(d), "invalid dependency name {d:?}");
            }
            for cmd in s.build.iter().chain(&s.stage) {
                ensure!(!cmd.is_empty() && !cmd[0].is_empty(), "empty command");
                for arg in cmd {
                    ensure!(!arg.contains('\0'), "NUL in command");
                    expand(arg, &[("stage", "/stage")])?;
                }
            }
        }
        Ok(())
    }

    fn validate_channels(&self) -> Result<()> {
        ensure!(
            self.channels.len() <= MAX_CHANNELS,
            "more than {MAX_CHANNELS} channels"
        );
        let mut seen = std::collections::HashSet::new();
        for c in &self.channels {
            ensure!(
                valid_channel_id(&c.id),
                "invalid channel id {:?} (use a-z, 0-9 and -, at most 32)",
                c.id
            );
            ensure!(
                seen.insert(c.id.as_str()),
                "duplicate channel id {:?}",
                c.id
            );
            let n = c.name.chars().count();
            ensure!(
                !c.name.trim().is_empty() && n <= 32 && !c.name.chars().any(char::is_control),
                "invalid name of channel {:?}",
                c.id
            );
            if let Some(tag) = &c.tag {
                channel_tag_regex(tag)
                    .with_context(|| format!("invalid tag rule of channel {:?}", c.id))?;
            }
        }
        ensure!(
            self.channels.iter().filter(|c| c.default).count() <= 1,
            "more than one default channel"
        );
        Ok(())
    }

    /// The channels in manifest order: the declared ones, or the implicit Stable channel of
    /// full releases. Exactly one is `default` (the marked one, else the first).
    pub fn channel_list(&self) -> Vec<ManifestChannel> {
        if self.channels.is_empty() {
            return vec![ManifestChannel {
                id: "stable".into(),
                name: "Stable".into(),
                tag: None,
                prerelease: Some(false),
                default: true,
                unknown: BTreeMap::new(),
            }];
        }
        let mut list = self.channels.clone();
        if !list.iter().any(|c| c.default) {
            list[0].default = true;
        }
        list
    }

    /// Release asset and checksum asset names for one architecture.
    pub fn release_asset(&self, arch: &str) -> Option<(String, String)> {
        self.release_asset_for(&self.version, arch)
    }

    /// The asset names `[install.release]` gives for another version of this extension (a
    /// release listed by tag). `None` for a version the manifest would not accept.
    pub fn release_asset_for(&self, version: &str, arch: &str) -> Option<(String, String)> {
        if !valid_arch(arch) || !valid_version(version) {
            return None;
        }
        let r = self.install.release.as_ref()?;
        let asset = expand(&r.asset, &[("version", version), ("arch", arch)]).ok()?;
        file_name(&asset).ok()?;
        let sum = expand(
            &r.sha256_asset,
            &[
                ("version", version),
                ("arch", arch),
                ("asset", asset.as_str()),
            ],
        )
        .ok()?;
        file_name(&sum).ok()?;
        Some((asset, sum))
    }
}

fn valid_arch(arch: &str) -> bool {
    matches!(arch, "x86_64" | "aarch64")
}

/// A single non-empty file-name component, safe to join under a directory.
fn file_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.chars().any(|c| matches!(c, '/' | '\\' | '\0')),
        "not a plain file name {name:?}"
    );
    Ok(())
}

/// Ids MyGS uses for built-in sources and extension installation jobs.
const RESERVED_IDS: [&str; 4] = ["steam", "local", "epic", "extensions"];

/// Whether a built-in source, store or installation job already owns `id`.
pub fn reserved_id(id: &str) -> bool {
    RESERVED_IDS.contains(&id) || matches!(id, "gog" | "amazon")
}

pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !RESERVED_IDS.contains(&id)
        && !b.is_empty()
        && b.len() <= 32
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn valid_version(v: &str) -> bool {
    // The first character must be alphanumeric so a version never collides with the
    // installer's dot files (`.current`, `.previous`, `.staging-*`) or looks like a flag.
    v.bytes().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && v.len() <= 32
        && !v.contains("..")
        && v != "data"
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c))
}

fn valid_tool(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 64
        && t.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
}

fn image(path: &str, svg_allowed: bool) -> Result<PathBuf> {
    let p = safe_relative(path)?;
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" | "webp" => Ok(p),
        "svg" if svg_allowed => Ok(p),
        _ => bail!("unsupported image type {path:?}"),
    }
}

/// A non-empty relative path made only of normal components, with no trailing `/`.
pub fn safe_relative(path: &str) -> Result<PathBuf> {
    ensure!(
        !path.is_empty() && !path.contains('\0') && !path.contains("//") && !path.ends_with('/'),
        "invalid path {path:?}"
    );
    ensure!(
        path.split('/').all(|s| s != "." && s != ".."),
        "path must be relative without . or .. ({path:?})"
    );
    let p = Path::new(path);
    ensure!(
        p.components().all(|c| matches!(c, Component::Normal(_))),
        "path must be relative without . or .. ({path:?})"
    );
    Ok(p.to_path_buf())
}

/// Replace `{name}` placeholders; unknown or unclosed placeholders are errors.
pub fn expand(arg: &str, vars: &[(&str, &str)]) -> Result<String> {
    let mut out = String::new();
    let mut rest = arg;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let end = rest[start..].find('}').context("unclosed placeholder")? + start;
        let name = &rest[start + 1..end];
        let value = vars
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| *v)
            .with_context(|| format!("unknown placeholder {{{name}}}"))?;
        out.push_str(value);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{valid_games_folder, valid_id};

    #[test]
    fn games_folder_names_are_one_plain_folder() {
        for good in [
            "Steam",
            "Epic Games",
            "gog",
            "a",
            &"x".repeat(64),
            "Ünïcode 2",
        ] {
            assert!(valid_games_folder(good), "refused {good:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "a\0b",
            "a\nb",
            " a",
            "a ",
            ".a",
            "a.",
            &"x".repeat(65),
        ] {
            assert!(!valid_games_folder(bad), "accepted {bad:?}");
        }
    }

    #[test]
    fn games_folder_defaults_to_the_id_and_is_checked() {
        let parse = |extra: &str| {
            super::Manifest::parse(&format!(
                "id = \"emu\"\nname = \"Emu\"\nversion = \"1\"\nlicense = \"MIT\"\nprotocol = 3\n\
                 roles = [\"emulator\"]\nadapter = \"bin/a\"\n{extra}[assets]\nicon = \"i.png\"\n\
                 logo = \"l.png\"\nbadge = \"b.svg\"\n[install.release]\nasset = \"e.tar\"\n\
                 sha256_asset = \"e.sha\"\n"
            ))
        };
        let plain = parse("").unwrap();
        assert_eq!(plain.games_folder(), "emu");
        assert!(plain.unknown_keys().is_empty());
        assert_eq!(
            parse("games_folder = \"My Emu\"\n").unwrap().games_folder(),
            "My Emu"
        );
        for bad in ["\"a/b\"", "\"..\"", "\"\"", "\" x\""] {
            assert!(parse(&format!("games_folder = {bad}\n")).is_err(), "{bad}");
        }
    }

    #[test]
    fn extension_job_store_ids_are_reserved() {
        for id in ["steam", "local", "epic", "extensions"] {
            assert!(!valid_id(id), "accepted reserved id {id}");
        }
        assert!(valid_id("testemu"));
    }
}
