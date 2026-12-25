//! Placeholders and `if` fallback lists for recomp paths.
use crate::format::Place;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub install: PathBuf,
    pub data: PathBuf,
    pub home: PathBuf,
    pub config: PathBuf,
    pub local: PathBuf,
    pub documents: PathBuf,
    pub inputs: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceError {
    UnknownPlaceholder(String),
    UnknownInput(String),
    ClimbsOut(String),
    Outside(String),
    Empty,
    Root(String),
}

impl PlaceError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownPlaceholder(_) => "recomp-unknown-placeholder",
            Self::UnknownInput(_) => "recomp-unknown-input",
            Self::ClimbsOut(_) => "recomp-path-escape",
            Self::Outside(_) => "recomp-path-outside",
            Self::Empty => "recomp-place-empty",
            Self::Root(_) => "recomp-place-root",
        }
    }
}

impl fmt::Display for PlaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPlaceholder(name) => write!(f, "unknown placeholder {{{name}}}"),
            Self::UnknownInput(id) => write!(f, "no path is chosen for input {id}"),
            Self::ClimbsOut(path) => write!(f, "path {path:?} climbs out with .."),
            Self::Outside(path) => write!(f, "path {path:?} is outside the recomp's folders"),
            Self::Empty => f.write_str("the place list has no fallback"),
            Self::Root(path) => write!(f, "root path {path:?} is not absolute"),
        }
    }
}

impl std::error::Error for PlaceError {}

impl Places {
    pub fn new(install: impl Into<PathBuf>, data: impl Into<PathBuf>) -> Result<Self, PlaceError> {
        let install = install.into();
        let data = data.into();
        for path in [&install, &data] {
            if !path.is_absolute() {
                return Err(PlaceError::Root(path.to_string_lossy().into_owned()));
            }
        }
        let home = data.join("home");
        let config = home.join(".config");
        let local = home.join(".local").join("share");
        let documents = home.join("Documents");
        Ok(Self {
            install,
            data,
            home,
            config,
            local,
            documents,
            inputs: BTreeMap::new(),
        })
    }

    pub fn with_inputs(mut self, inputs: BTreeMap<String, PathBuf>) -> Self {
        self.inputs = inputs;
        self
    }

    pub fn substitute(&self, template: &str) -> Result<String, PlaceError> {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let Some(end) = after.find('}') else {
                return Err(PlaceError::UnknownPlaceholder(rest[start..].to_string()));
            };
            let name = &after[..end];
            let value = match name {
                "install" => self.install.to_string_lossy().into_owned(),
                "data" => self.data.to_string_lossy().into_owned(),
                "home" => self.home.to_string_lossy().into_owned(),
                "config" => self.config.to_string_lossy().into_owned(),
                "local" | "appdata" => self.local.to_string_lossy().into_owned(),
                "documents" => self.documents.to_string_lossy().into_owned(),
                "game" => self
                    .inputs
                    .get("game")
                    .map(|path| path.to_string_lossy().into_owned())
                    .ok_or_else(|| PlaceError::UnknownInput("game".to_string()))?,
                _ => {
                    if let Some(id) = name.strip_prefix("input:") {
                        self.inputs
                            .get(id)
                            .map(|path| path.to_string_lossy().into_owned())
                            .ok_or_else(|| PlaceError::UnknownInput(id.to_string()))?
                    } else {
                        return Err(PlaceError::UnknownPlaceholder(name.to_string()));
                    }
                }
            };
            out.push_str(&value);
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        if out.split(['/', '\\']).any(|part| part == "..") {
            return Err(PlaceError::ClimbsOut(template.to_string()));
        }
        Ok(out)
    }

    fn resolve_inside(&self, template: &str, allow_inputs: bool) -> Result<PathBuf, PlaceError> {
        let text = self.substitute(template)?;
        let raw = PathBuf::from(&text);
        let joined = if raw.is_absolute() {
            raw
        } else if let Some(relative) = text.strip_prefix("recompdata/") {
            self.data.join(relative)
        } else {
            self.install.join(raw)
        };
        let mut normalized = PathBuf::new();
        for component in joined.components() {
            match component {
                Component::RootDir => normalized.push(Component::RootDir.as_os_str()),
                Component::CurDir => {}
                Component::Normal(part) => normalized.push(part),
                Component::ParentDir => return Err(PlaceError::ClimbsOut(template.to_string())),
                Component::Prefix(_) => return Err(PlaceError::Outside(template.to_string())),
            }
        }
        let inside_owned =
            normalized.starts_with(&self.install) || normalized.starts_with(&self.data);
        let inside_input = allow_inputs
            && self
                .inputs
                .values()
                .any(|input| normalized.starts_with(input));
        if !(inside_owned || inside_input) {
            return Err(PlaceError::Outside(template.to_string()));
        }
        Ok(normalized)
    }

    /// Resolve a path for reading or for a value passed to the program. A picked input
    /// is allowed as well as the recomp's install and data folders.
    pub fn resolve_read(&self, template: &str) -> Result<PathBuf, PlaceError> {
        self.resolve_inside(template, true)
    }

    /// Resolve a path MyGS or the game may write or back up. Only the recomp's install
    /// and data folders are allowed; a picked input is never owned by the recomp.
    pub fn resolve_write(&self, template: &str) -> Result<PathBuf, PlaceError> {
        self.resolve_inside(template, false)
    }

    fn resolve_list_with(&self, list: &[Place], write: bool) -> Result<PathBuf, PlaceError> {
        let mut fallback: Option<&Place> = None;
        for place in list {
            match &place.if_exists {
                Some(condition) => {
                    let condition = self.resolve_read(condition)?;
                    if std::fs::symlink_metadata(&condition).is_ok() {
                        return if write {
                            self.resolve_write(&place.path)
                        } else {
                            self.resolve_read(&place.path)
                        };
                    }
                }
                None => fallback = Some(place),
            }
        }
        match fallback {
            Some(place) if write => self.resolve_write(&place.path),
            Some(place) => self.resolve_read(&place.path),
            None => Err(PlaceError::Empty),
        }
    }

    pub fn resolve_list_read(&self, list: &[Place]) -> Result<PathBuf, PlaceError> {
        self.resolve_list_with(list, false)
    }

    pub fn resolve_list_write(&self, list: &[Place]) -> Result<PathBuf, PlaceError> {
        self.resolve_list_with(list, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn places() -> (tempfile::TempDir, Places) {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let install = root.join("game");
        let data = root.join("game.data");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&data).unwrap();
        let input = root.join("dump.nup");
        fs::write(&input, b"x").unwrap();
        let mut places = Places::new(&install, &data).unwrap();
        places.inputs.insert("game".into(), input);
        (dir, places)
    }

    #[test]
    fn places_fill_and_if_lists_fall_back() {
        let (dir, places) = places();
        assert_eq!(places.home, places.data.join("home"));
        assert_eq!(places.config, places.data.join("home/.config"));
        assert_eq!(places.local, places.data.join("home/.local/share"));
        assert_eq!(places.documents, places.data.join("home/Documents"));

        assert_eq!(
            places.resolve_read("{install}/build/file").unwrap(),
            places.install.join("build/file")
        );
        assert_eq!(
            places.resolve_read("{data}/cache").unwrap(),
            places.data.join("cache")
        );
        assert_eq!(
            places
                .resolve_read("{config}/example/settings.ini")
                .unwrap(),
            places.config.join("example/settings.ini")
        );
        assert_eq!(
            places.resolve_read("{local}/example/saves").unwrap(),
            places.local.join("example/saves")
        );
        assert_eq!(
            places.resolve_read("{home}/file").unwrap(),
            places.home.join("file")
        );
        assert_eq!(
            places.resolve_read("{documents}/file").unwrap(),
            places.documents.join("file")
        );
        assert_eq!(
            places.resolve_read("{input:game}").unwrap(),
            dir.path().join("dump.nup")
        );
        assert_eq!(
            places.resolve_read("relative/file").unwrap(),
            places.install.join("relative/file")
        );
        assert_eq!(
            places
                .substitute("--copy={input:game} --data={data}")
                .unwrap(),
            format!(
                "--copy={} --data={}",
                dir.path().join("dump.nup").display(),
                places.data.display()
            )
        );

        let list = vec![
            Place {
                path: "{install}/portable.ini".into(),
                if_exists: Some("{install}/portable.txt".into()),
            },
            Place {
                path: "{install}/fallback-one.ini".into(),
                if_exists: None,
            },
            Place {
                path: "{install}/second.ini".into(),
                if_exists: Some("{install}/second.txt".into()),
            },
            Place {
                path: "{data}/fallback.ini".into(),
                if_exists: None,
            },
        ];
        assert_eq!(
            places.resolve_list_read(&list).unwrap(),
            places.data.join("fallback.ini")
        );
        fs::write(places.install.join("portable.txt"), b"").unwrap();
        assert_eq!(
            places.resolve_list_read(&list).unwrap(),
            places.install.join("portable.ini")
        );
        fs::remove_file(places.install.join("portable.txt")).unwrap();
        fs::write(places.install.join("second.txt"), b"").unwrap();
        assert_eq!(
            places.resolve_list_read(&list).unwrap(),
            places.install.join("second.ini")
        );
        let no_if = vec![Place {
            path: "{install}/only.ini".into(),
            if_exists: None,
        }];
        assert_eq!(
            places.resolve_list_read(&no_if).unwrap(),
            places.install.join("only.ini")
        );
        let no_fallback = vec![Place {
            path: "{install}/a.ini".into(),
            if_exists: Some("{install}/missing.txt".into()),
        }];
        assert_eq!(
            places.resolve_list_read(&no_fallback),
            Err(PlaceError::Empty)
        );
    }

    #[test]
    fn climbing_out_is_refused() {
        let (dir, places) = places();
        let outside = dir.path().join("outside");
        for template in [
            "{install}/../outside",
            "{data}/x/../../outside",
            "{config}/../../outside",
            "{home}/../outside",
            "--path={data}/../outside",
            "/etc/passwd",
            "{install}/a/../../../etc/passwd",
        ] {
            assert!(
                places.resolve_read(template).is_err(),
                "{template} should be refused"
            );
        }
        assert!(places.resolve_read("{unknown}/x").is_err());
        assert!(places.resolve_read("{input:nope}").is_err());
        assert!(places.substitute("{install}/{").is_err());
        assert_eq!(
            places.resolve_read("{install}/ok").unwrap(),
            places.install.join("ok")
        );
        assert!(!outside.exists());
    }

    #[test]
    fn relative_or_empty_roots_are_refused() {
        for (install, data) in [
            ("", "/data"),
            ("game", "/data"),
            ("./game", "/data"),
            ("/install", ""),
            ("/install", "game.data"),
        ] {
            let error = Places::new(install, data).unwrap_err();
            assert_eq!(error.code(), "recomp-place-root", "{install:?} {data:?}");
        }
        assert!(Places::new("/install", "/data").is_ok());
    }

    #[test]
    fn recompdata_paths_resolve_to_data() {
        let (_dir, places) = places();
        assert_eq!(
            places.resolve_read("recompdata/game/program").unwrap(),
            places.data.join("game/program")
        );
        assert_eq!(
            places.resolve_write("recompdata/saves/profile").unwrap(),
            places.data.join("saves/profile")
        );
        assert!(places.resolve_read("recompdata/../outside").is_err());
        assert_eq!(
            places
                .resolve_read("{install}/recompdata/game/program")
                .unwrap(),
            places.install.join("recompdata/game/program")
        );
    }

    #[test]
    fn writes_never_resolve_into_an_input() {
        let (dir, places) = places();
        let input = dir.path().join("dump.nup");
        assert_eq!(
            places.resolve_read("{input:game}/x.ini").unwrap(),
            input.join("x.ini")
        );
        assert_eq!(
            places.resolve_write("{input:game}/x.ini"),
            Err(PlaceError::Outside("{input:game}/x.ini".into()))
        );
        assert_eq!(
            places.resolve_write("{install}/x.ini").unwrap(),
            places.install.join("x.ini")
        );
        assert_eq!(
            places.resolve_write("{config}/x.ini").unwrap(),
            places.config.join("x.ini")
        );
        let input_list = vec![Place {
            path: "{input:game}/x.ini".into(),
            if_exists: None,
        }];
        assert_eq!(
            places.resolve_list_write(&input_list),
            Err(PlaceError::Outside("{input:game}/x.ini".into()))
        );
        assert_eq!(
            places.resolve_list_read(&input_list).unwrap(),
            input.join("x.ini")
        );
    }
}
