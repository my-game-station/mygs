//! Explicit account ownership for MyGS-created or independently imported Steam prefixes.
//! Version 1 binds one account and one game; version 2 binds one account to a shared
//! launcher environment (`ext-*`), where every game of that account may run.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u8,
    environment: String,
    steam_id: String,
    /// `None` for a shared (version 2) binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_id: Option<String>,
    prefix: PathBuf,
}
fn path(root: &Path, environment: &str) -> Result<PathBuf> {
    ensure!(
        !environment.is_empty()
            && environment != "."
            && environment != ".."
            && environment.len() <= 128
            && environment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "Invalid Steam environment identity"
    );
    Ok(root
        .join("environment-accounts")
        .join(format!("{environment}.json")))
}
fn binding(environment: &str, steam_id: &str, app: &str, prefix: &Path) -> Result<Binding> {
    crate::valid_app(app)?;
    Ok(Binding {
        version: 1,
        app_id: Some(app.into()),
        ..shared(environment, steam_id, prefix)?
    })
}
fn shared(environment: &str, steam_id: &str, prefix: &Path) -> Result<Binding> {
    ensure!(
        steam_id.len() == 17
            && steam_id.bytes().all(|b| b.is_ascii_digit())
            && steam_id.parse::<u64>().is_ok(),
        "Invalid Steam environment account"
    );
    ensure!(
        prefix.is_absolute() && prefix.is_dir(),
        "Steam environment directory is unavailable"
    );
    Ok(Binding {
        version: 2,
        environment: environment.into(),
        steam_id: steam_id.into(),
        app_id: None,
        prefix: prefix.canonicalize()?,
    })
}
/// The binding `record` must equal: rebuilt from its own fields, so it is well formed.
fn expected(record: &Binding, environment: &str) -> Result<Binding> {
    match (record.version, &record.app_id) {
        (1, Some(app)) => binding(environment, &record.steam_id, app, &record.prefix),
        (2, None) => shared(environment, &record.steam_id, &record.prefix),
        _ => anyhow::bail!("Invalid Steam environment ownership metadata"),
    }
}
fn read(path: &Path) -> Result<Binding> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(
        file.metadata()?.is_file() && file.metadata()?.len() <= 16 * 1024,
        "Invalid Steam environment account record"
    );
    let mut bytes = Vec::new();
    file.take(16 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 16 * 1024,
        "Invalid Steam environment account record"
    );
    serde_json::from_slice(&bytes).context("Invalid Steam environment account record")
}
/// Ownership metadata only. This does not authenticate, read a token or start a service.
pub fn has_binding(root: &Path, environment: &str) -> Result<bool> {
    let file = path(root, environment)?;
    let record = match read(&file) {
        Ok(record) => record,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    ensure!(
        record.environment == environment && record == expected(&record, environment)?,
        "Invalid Steam environment ownership metadata"
    );
    Ok(true)
}
/// The account a binding names, `None` when the environment has none.
pub fn bound_account(root: &Path, environment: &str) -> Result<Option<String>> {
    if !has_binding(root, environment)? {
        return Ok(None);
    }
    Ok(Some(read(&path(root, environment)?)?.steam_id))
}
/// Bind a shared launcher environment to one Steam account: every game of that account may
/// use it, another account is refused. Idempotent.
pub fn bind_shared(root: &Path, environment: &str, steam_id: &str, prefix: &Path) -> Result<()> {
    write(root, environment, shared(environment, steam_id, prefix)?)
}
pub fn bind_environment(
    root: &Path,
    environment: &str,
    steam_id: &str,
    app: &str,
    prefix: &Path,
) -> Result<()> {
    write(
        root,
        environment,
        binding(environment, steam_id, app, prefix)?,
    )
}
fn write(root: &Path, environment: &str, record: Binding) -> Result<()> {
    let path = path(root, environment)?;
    if path.try_exists()? {
        ensure!(
            read(&path)? == record,
            "This Windows environment belongs to another game or Steam account"
        );
        return Ok(());
    }
    let parent = path.parent().unwrap();
    ensure!(
        !parent.is_symlink(),
        "Steam environment account directory cannot be a symbolic link"
    );
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(&serde_json::to_vec(&record)?)?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(&path) {
        Ok(_) => Ok(()),
        Err(_) => {
            ensure!(
                read(&path)? == record,
                "Steam environment ownership changed"
            );
            Ok(())
        }
    }
}
pub fn validate_environment(
    root: &Path,
    environment: &str,
    steam_id: &str,
    app: &str,
    prefix: &Path,
) -> Result<()> {
    let mut expected = binding(environment, steam_id, app, prefix)?;
    let actual = read(&path(root, environment)?).context("Standalone play needs an account-owned Windows environment. Create or import an independent environment in Game options")?;
    if actual.version == 2 {
        expected = shared(environment, steam_id, prefix)?;
    }
    ensure!(
        actual == expected,
        "This Windows environment belongs to another game or Steam account. Choose its own environment in Game options"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "76561198000000000";
    const B: &str = "76561198000000001";
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().join("prefix");
        fs::create_dir(&prefix).unwrap();
        (root, prefix)
    }
    #[test]
    fn a_shared_binding_accepts_every_app_of_its_account() {
        let (root, prefix) = fixture();
        assert_eq!(bound_account(root.path(), "ext-x-connect").unwrap(), None);
        bind_shared(root.path(), "ext-x-connect", A, &prefix).unwrap();
        bind_shared(root.path(), "ext-x-connect", A, &prefix).unwrap();
        for app in ["620", "4099820"] {
            validate_environment(root.path(), "ext-x-connect", A, app, &prefix).unwrap();
        }
        assert!(has_binding(root.path(), "ext-x-connect").unwrap());
        assert_eq!(
            bound_account(root.path(), "ext-x-connect")
                .unwrap()
                .as_deref(),
            Some(A)
        );
    }
    #[test]
    fn another_account_is_refused() {
        let (root, prefix) = fixture();
        bind_shared(root.path(), "ext-x-connect", A, &prefix).unwrap();
        assert!(bind_shared(root.path(), "ext-x-connect", B, &prefix).is_err());
        assert!(validate_environment(root.path(), "ext-x-connect", B, "620", &prefix).is_err());
        assert!(bind_environment(root.path(), "ext-x-connect", A, "620", &prefix).is_err());
    }
    #[test]
    fn a_version_1_binding_still_reads() {
        let (root, prefix) = fixture();
        let dir = root.path().join("environment-accounts");
        fs::create_dir(&dir).unwrap();
        let old = serde_json::json!({"version":1,"environment":"steam-account-1","steam_id":A,"app_id":"620","prefix":prefix.canonicalize().unwrap()});
        fs::write(dir.join("steam-account-1.json"), old.to_string()).unwrap();
        assert!(has_binding(root.path(), "steam-account-1").unwrap());
        validate_environment(root.path(), "steam-account-1", A, "620", &prefix).unwrap();
        assert!(validate_environment(root.path(), "steam-account-1", A, "621", &prefix).is_err());
        assert_eq!(
            bound_account(root.path(), "steam-account-1")
                .unwrap()
                .as_deref(),
            Some(A)
        );
    }
}
