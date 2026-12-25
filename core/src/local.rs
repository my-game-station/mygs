//! Games the user adds by hand: an executable, its arguments and working directory.
use crate::{LibraryGame, exclusive_lock::ExclusiveLock, sha256_hex};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocalPlatform {
    #[default]
    Native,
    Windows,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalGame {
    pub key: String,
    pub name: String,
    pub executable: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub platform: LocalPlatform,
    #[serde(
        default,
        alias = "environmentId",
        skip_serializing_if = "Option::is_none"
    )]
    pub environment_id: Option<String>,
    /// A setup session is visible in the library, but is never a normal Play target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer_session: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    games: Vec<LocalGame>,
}

pub fn load(path: &Path) -> Result<Vec<LocalGame>> {
    let Some(bytes) = crate::read_limited(path) else {
        ensure!(
            !path.exists(),
            "{} is not a readable file under 1 MiB",
            path.display()
        );
        return Ok(Vec::new());
    };
    let file: File = serde_json::from_slice(&bytes).context("invalid local games file")?;
    validate_games(&file.games)?;
    Ok(file.games)
}

impl LocalGame {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.key.is_empty()
                && self.key.len() <= 64
                && self
                    .key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "invalid local game key"
        );
        ensure!(
            !self.name.trim().is_empty()
                && self.name.chars().count() <= 200
                && !self.name.chars().any(char::is_control),
            "invalid local game name"
        );
        for path in [&self.executable, &self.cwd] {
            ensure!(
                path.is_absolute()
                    && path.as_os_str().len() <= 4096
                    && !path.as_os_str().as_encoded_bytes().contains(&0)
                    && !path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir)),
                "local game paths must be safe and absolute"
            );
        }
        ensure!(
            self.args.len() <= 256
                && self
                    .args
                    .iter()
                    .all(|a| a.len() <= 8192 && !a.contains('\0')),
            "invalid local game arguments"
        );
        ensure!(
            self.environment_id.as_ref().is_none_or(|id| !id.is_empty()
                && id.len() < 100
                && id != "."
                && id != ".."
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))),
            "invalid environment identity"
        );
        ensure!(
            self.installer_session
                .as_ref()
                .is_none_or(|id| !id.is_empty()
                    && id.len() <= 100
                    && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')),
            "invalid installer identity"
        );
        Ok(())
    }
    pub fn library_game(&self) -> LibraryGame {
        let installed = std::fs::metadata(&self.executable).is_ok_and(|m| {
            m.is_file()
                && (self.platform == LocalPlatform::Windows || m.permissions().mode() & 0o111 != 0)
        }) && self.cwd.is_dir();
        let needs_environment =
            self.platform == LocalPlatform::Windows && self.environment_id.is_none();
        let ready = installed && !needs_environment && self.installer_session.is_none();
        LibraryGame {
            id: sha256_hex(&format!("local:{}", self.key)),
            source: "local".into(),
            source_id: self.key.clone(),
            name: self.name.clone(),
            identity: None,
            ids: Vec::new(),
            installed,
            controllers: None,
            launch_ready: ready,
            readiness_reason: if ready {
                String::new()
            } else if self.installer_session.is_some() {
                "local-installer-pending".into()
            } else if !installed {
                "local-executable-missing".into()
            } else {
                "local-environment-required".into()
            },
        }
    }
}

fn validate_games(games: &[LocalGame]) -> Result<()> {
    ensure!(games.len() <= 4096, "too many local games");
    let mut keys = BTreeSet::new();
    for game in games {
        game.validate()?;
        ensure!(keys.insert(&game.key), "duplicate local game key");
    }
    Ok(())
}

fn lock(path: &Path) -> Result<ExclusiveLock> {
    ensure!(path.is_absolute(), "local games path must be absolute");
    let parent = path.parent().context("local games file has no directory")?;
    fs::create_dir_all(parent)?;
    ensure!(
        !fs::symlink_metadata(parent)?.file_type().is_symlink(),
        "local games directory is a symlink"
    );
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path.with_extension("lock"))?;
    ExclusiveLock::new(file)
        .ok()
        .context("cannot lock local games")
}
fn write(path: &Path, games: Vec<LocalGame>) -> Result<()> {
    validate_games(&games)?;
    let bytes = serde_json::to_vec_pretty(&File { games })?;
    ensure!(bytes.len() <= 1024 * 1024, "local games file exceeds 1 MiB");
    let mut temporary = tempfile::NamedTempFile::new_in(
        path.parent().context("local games file has no directory")?,
    )?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|e| e.error)?;
    fs::File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}
pub fn add(path: &Path, game: LocalGame) -> Result<()> {
    let _lock = lock(path)?;
    let mut games = load(path)?;
    ensure!(
        !games.iter().any(|g| g.key == game.key),
        "local game key already exists"
    );
    games.push(game);
    write(path, games)
}
pub fn update(path: &Path, game: LocalGame) -> Result<()> {
    let _lock = lock(path)?;
    let mut games = load(path)?;
    let existing = games
        .iter_mut()
        .find(|g| g.key == game.key)
        .context("local game is not registered")?;
    *existing = game;
    write(path, games)
}
pub fn remove(path: &Path, key: &str) -> Result<()> {
    let _lock = lock(path)?;
    let mut games = load(path)?;
    let index = games
        .iter()
        .position(|g| g.key == key)
        .context("local game is not registered")?;
    games.remove(index);
    write(path, games)
}
