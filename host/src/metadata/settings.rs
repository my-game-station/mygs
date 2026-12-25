//! `<config>/mygs/metadata.json`: which game information sources are on, and their order.
//! Never a key.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;
const LIMIT: u64 = 64 * 1024;

/// The settings file in `<config>/mygs`.
pub fn path(config: &Path) -> PathBuf {
    config.join("metadata.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSetting {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub sources: BTreeMap<String, SourceSetting>,
    /// The owner's order of the sources, by id. Unknown ids are passed over and a missing
    /// one takes its default place at the end (`order()`).
    #[serde(default = "default_order")]
    pub order: Vec<String>,
}

fn default_order() -> Vec<String> {
    super::SOURCES
        .iter()
        .map(|source| source.id.to_owned())
        .collect()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            sources: BTreeMap::new(),
            order: default_order(),
        }
    }
}

impl Settings {
    /// The file, or the defaults when it is missing, too large, unreadable or of another
    /// version.
    pub fn load(path: &Path) -> Self {
        use std::io::Read;
        let mut text = String::new();
        let read = std::fs::File::open(path)
            .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut text));
        match read {
            Ok(n) if (n as u64) <= LIMIT => serde_json::from_str::<Settings>(&text)
                .ok()
                .filter(|settings| settings.version == VERSION)
                .unwrap_or_default(),
            _ => Self::default(),
        }
    }

    /// The owner's switch for `id`: as stored, else the source's default (only the keyless
    /// source is on by default).
    pub fn enabled(&self, id: &str) -> bool {
        self.sources
            .get(id)
            .map(|source| source.enabled)
            .unwrap_or_else(|| super::source(id).is_some_and(|source| source.fields.is_empty()))
    }

    pub fn set(&mut self, id: &str, enabled: bool) {
        self.sources
            .insert(id.to_owned(), SourceSetting { enabled });
    }

    /// Every known source id once, in the owner's order.
    pub fn order(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        let known = self
            .order
            .iter()
            .filter_map(|id| super::source(id))
            .chain(super::SOURCES);
        for source in known {
            if !out.contains(&source.id) {
                out.push(source.id);
            }
        }
        out
    }

    /// Set the order; `ids` must name every known source exactly once.
    pub fn set_order(&mut self, ids: &[&str]) -> Result<(), super::Refusal> {
        let permutation = ids.len() == super::SOURCES.len()
            && super::SOURCES
                .iter()
                .all(|source| ids.iter().filter(|id| **id == source.id).count() == 1);
        if !permutation {
            return Err("invalid-order");
        }
        self.order = ids.iter().map(|id| (*id).to_owned()).collect();
        Ok(())
    }

    /// Write atomically, mode 0600.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(&serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let settings = Settings::load(&file);
        assert!(settings.enabled("steam-store"));
        assert!(settings.enabled("wikidata"));
        assert!(!settings.enabled("igdb") && !settings.enabled("steamgriddb"));
        assert!(!settings.enabled("unknown"));
        let mut changed = settings.clone();
        changed.set("steam-store", false);
        changed.set("igdb", true);
        changed.save(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"version": 1, "sources": {
                "igdb": {"enabled": true}, "steam-store": {"enabled": false}},
                "order": ["steam-store", "igdb", "steamgriddb", "wikidata"]})
        );
        assert_eq!(Settings::load(&file), changed);
        std::fs::write(&file, "{\"version\": 2, \"sources\": {}}").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
    }

    #[test]
    fn order_defaults_and_accepts_only_a_permutation() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let mut settings = Settings::load(&file);
        assert_eq!(
            settings.order(),
            ["steam-store", "igdb", "steamgriddb", "wikidata"]
        );
        for wrong in [
            &["igdb", "steamgriddb"][..],
            &["igdb", "igdb", "steamgriddb"],
            &["igdb", "steamgriddb", "unknown"],
            &["igdb", "steamgriddb", "steam-store"],
            &["igdb", "steamgriddb", "steam-store", "igdb"],
        ] {
            assert_eq!(settings.set_order(wrong), Err("invalid-order"));
        }
        assert_eq!(
            settings.order(),
            ["steam-store", "igdb", "steamgriddb", "wikidata"]
        );
        settings
            .set_order(&["steamgriddb", "wikidata", "steam-store", "igdb"])
            .unwrap();
        settings.save(&file).unwrap();
        assert_eq!(
            Settings::load(&file).order(),
            ["steamgriddb", "wikidata", "steam-store", "igdb"]
        );
        // A file from before the order, or one naming an unknown or missing source.
        std::fs::write(&file, r#"{"version": 1, "sources": {}}"#).unwrap();
        assert_eq!(
            Settings::load(&file).order(),
            ["steam-store", "igdb", "steamgriddb", "wikidata"]
        );
        std::fs::write(
            &file,
            r#"{"version": 1, "sources": {}, "order": ["gone", "steamgriddb", "steamgriddb"]}"#,
        )
        .unwrap();
        assert_eq!(
            Settings::load(&file).order(),
            ["steamgriddb", "steam-store", "igdb", "wikidata"]
        );
    }
}
