//! Remove only identified managed-core authentication caches. Saves and content are never walked.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
fn private_directory(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        let meta = fs::symlink_metadata(ancestor)?;
        ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "Managed Steam cache path traverses a link"
        );
    }
    let meta = path.metadata()?;
    ensure!(
        meta.uid() == unsafe { libc::geteuid() },
        "Managed Steam cache has another owner"
    );
    Ok(())
}
pub(crate) fn global_lock(
    runtime_directory: &Path,
) -> Result<mygs_library::exclusive_lock::ExclusiveLock> {
    private_directory(runtime_directory)?;
    ensure!(
        runtime_directory.metadata()?.permissions().mode() & 0o077 == 0,
        "Session runtime directory is not private"
    );
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(runtime_directory.join("mygs-steam-core.lock"))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "Steam core lock is invalid"
    );
    mygs_library::exclusive_lock::ExclusiveLock::try_new(file)
        .ok()
        .context("Stop standalone Steam before signing out")
}
fn remove_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file()
                    && !meta.file_type().is_symlink()
                    && meta.uid() == unsafe { libc::geteuid() },
                "Managed Steam login cache needs manual review"
            );
            private_directory(path.parent().context("Cache parent is unavailable")?)?;
            fs::remove_file(path)?;
            fs::File::open(path.parent().unwrap())?.sync_all()?;
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
fn validated_runtime(
    config: &super::standalone::RuntimeConfig,
    official: &[PathBuf],
) -> Result<Option<PathBuf>> {
    if !config.root.exists() {
        return Ok(None);
    }
    private_directory(&config.root)?;
    let root = config.root.canonicalize()?;
    ensure!(
        !official
            .iter()
            .filter_map(|path| path.canonicalize().ok())
            .any(|path| root == path),
        "Official Steam login state is not managed by MyGS"
    );
    let marker = root.join(".mygs-steam-runtime.json");
    let meta =
        fs::symlink_metadata(&marker).context("Managed Steam runtime identity is unavailable")?;
    ensure!(
        meta.is_file()
            && !meta.file_type().is_symlink()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.len() <= 4 * 1024 * 1024,
        "Managed Steam runtime identity is invalid"
    );
    let value: serde_json::Value = serde_json::from_slice(&fs::read(marker)?)?;
    ensure!(
        value["manifest_version"]
            .as_u64()
            .is_some_and(|version| version > 0),
        "Managed Steam runtime identity does not match"
    );
    Ok(Some(root))
}

struct LocalLogin {
    dev: u64,
    ino: u64,
    replacement: Option<Vec<u8>>,
}
fn check_login_metadata(meta: &fs::Metadata, owner: u32) -> Result<()> {
    ensure!(
        meta.is_file()
            && !meta.file_type().is_symlink()
            && meta.uid() == owner
            && meta.nlink() == 1
            && meta.len() <= 4 * 1024 * 1024,
        "Managed Steam login cache needs manual review"
    );
    Ok(())
}
fn session_exists(profile: &Path) -> Result<bool> {
    match fs::symlink_metadata(profile.join("session.json")) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
fn read_local_login(root: &Path) -> Result<Option<LocalLogin>> {
    use std::io::Read;
    let path = root.join("local.vdf");
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    check_login_metadata(&meta, unsafe { libc::geteuid() })?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.dev() == meta.dev() && opened.ino() == meta.ino(),
        "Managed Steam login cache needs manual review"
    );
    let mut bytes = Vec::new();
    file.by_ref()
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 4 * 1024 * 1024,
        "Managed Steam login cache needs manual review"
    );
    std::str::from_utf8(&bytes).context("Managed Steam login cache needs manual review")?;
    let mut value =
        crate::vdf::parse(&bytes).context("Managed Steam login cache needs manual review")?;
    fn remove_cache(value: &mut serde_json::Map<String, serde_json::Value>) -> bool {
        let mut changed = false;
        value.retain(|key, child| {
            if key.eq_ignore_ascii_case("ConnectCache") {
                changed = true;
                return false;
            }
            if let Some(object) = child.as_object_mut()
                && remove_cache(object)
            {
                changed = true;
                if object.is_empty() {
                    return false;
                }
            }
            true
        });
        changed
    }
    if !remove_cache(&mut value) {
        return Ok(None);
    }
    fn write_vdf(value: &serde_json::Map<String, serde_json::Value>, output: &mut String) {
        fn quote(value: &str) -> String {
            format!("\"{}\"", value.replace('\\', "\\\\").replace('\"', "\\\""))
        }
        for (key, value) in value {
            output.push_str(&quote(key));
            if let Some(object) = value.as_object() {
                output.push_str("\n{\n");
                write_vdf(object, output);
                output.push_str("}\n");
            } else if let Some(value) = value.as_str() {
                output.push(' ');
                output.push_str(&quote(value));
                output.push('\n');
            }
        }
    }
    let replacement = if value.is_empty() {
        None
    } else {
        let mut output = String::new();
        write_vdf(&value, &mut output);
        Some(output.into_bytes())
    };
    Ok(Some(LocalLogin {
        dev: meta.dev(),
        ino: meta.ino(),
        replacement,
    }))
}
fn clean_local_login(root: &Path, local: Option<LocalLogin>) -> Result<bool> {
    use std::io::Write;
    let Some(local) = local else {
        return Ok(false);
    };
    let path = root.join("local.vdf");
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.dev() == local.dev && meta.ino() == local.ino && !meta.file_type().is_symlink(),
        "Managed Steam login cache needs manual review"
    );
    if let Some(bytes) = local.replacement {
        let mut temporary = tempfile::NamedTempFile::new_in(root)?;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist(&path)?;
        fs::File::open(root)?.sync_all()?;
    } else {
        remove_file(&path)?;
    }
    Ok(true)
}
fn cleanup_leftover(
    config: &super::standalone::RuntimeConfig,
    profile: &Path,
    runtime: &Path,
    official: &[PathBuf],
) -> Result<bool> {
    // A metadata entry (including a suspicious link) still means "connected" here.
    if session_exists(profile)? || !config.root.exists() {
        return Ok(false);
    }
    let Ok(_lock) = global_lock(runtime) else {
        return Ok(false);
    };
    if session_exists(profile)? {
        return Ok(false);
    }
    let Some(root) = validated_runtime(config, official)? else {
        return Ok(false);
    };
    clean_local_login(&root, read_local_login(&root)?)
}
pub(crate) async fn cleanup_leftover_for_profile(profile: &Path) -> Result<()> {
    if profile != crate::default_root()? || session_exists(profile)? {
        return Ok(());
    }
    let config = super::standalone::RuntimeConfig::from_env()?;
    if !config.root.exists() {
        return Ok(());
    }
    let runtime = mygs_library::home::get()
        .runtime
        .clone()
        .context("Session runtime directory is unavailable")?;
    let official = crate::steam::default_client_roots();
    let profile = profile.to_owned();
    tokio::task::spawn_blocking(move || cleanup_leftover(&config, &profile, &runtime, &official))
        .await??;
    Ok(())
}
fn valid_account(account: &str) -> bool {
    account.len() == 17 && account.bytes().all(|b| b.is_ascii_digit())
}
/// The accounts with a home under our own runtime's home.
fn known_accounts(config: &super::standalone::RuntimeConfig) -> Result<Vec<String>> {
    let homes = match fs::read_dir(config.home.join("accounts")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        homes => homes?,
    };
    let mut accounts = vec![];
    for home in homes {
        if let Ok(name) = home?.file_name().into_string()
            && valid_account(&name)
        {
            accounts.push(name);
        }
    }
    Ok(accounts)
}
/// `account` alone, or every known one.
fn cleanup(
    config: &super::standalone::RuntimeConfig,
    runtime_directory: &Path,
    account: Option<&str>,
    official: &[PathBuf],
) -> Result<()> {
    ensure!(
        account.is_none_or(valid_account),
        "Steam account identity is invalid"
    );
    let _lock = global_lock(runtime_directory)?;
    let Some(root) = validated_runtime(config, official)? else {
        return Ok(());
    };
    // Validate local.vdf before deleting anything, so suspicious state is left intact.
    let local = read_local_login(&root)?;
    // Steam's global login/sentry caches. userdata and all per-app data are deliberately absent.
    for relative in ["config/config.vdf", "config/loginusers.vdf", "registry.vdf"] {
        remove_file(&root.join(relative))?;
    }
    clean_local_login(&root, local)?;
    for entry in fs::read_dir(&root)?.take(4097) {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.len() > 4
            && name.starts_with("ssfn")
            && name[4..].bytes().all(|b| b.is_ascii_digit())
        {
            remove_file(&entry.path())?;
        }
    }
    let logs = root.join("logs");
    if logs.exists() {
        private_directory(&logs)?;
        for entry in fs::read_dir(logs)?.take(4097) {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                remove_file(&entry.path())?;
            }
        }
    }
    let accounts = match account {
        Some(account) => vec![account.to_owned()],
        None => known_accounts(config)?,
    };
    for account in accounts {
        let scoped = config.home.join("accounts").join(account);
        if !scoped.exists() {
            continue;
        }
        private_directory(&scoped)?;
        for relative in [
            ".steam/registry.vdf",
            ".steam/config/config.vdf",
            ".steam/config/loginusers.vdf",
        ] {
            remove_file(&scoped.join(relative))?;
        }
    }
    Ok(())
}
pub(crate) async fn cleanup_for_profile(profile: &Path, account: &str) -> Result<()> {
    cleanup_profile(profile, Some(account.to_owned())).await
}
/// The same for a sign-out that does not know the account: every account of our own runtime,
/// never the owner's Steam client.
pub(crate) async fn cleanup_every_account(profile: &Path) -> Result<()> {
    cleanup_profile(profile, None).await
}
async fn cleanup_profile(profile: &Path, account: Option<String>) -> Result<()> {
    // A custom account service has no implicit association with the process's
    // runtime roots. Never guess another profile's cache location (including tests).
    if profile != crate::default_root()? {
        return Ok(());
    }
    let config = super::standalone::RuntimeConfig::from_env()?;
    if !config.root.exists() {
        return Ok(());
    }
    let runtime = mygs_library::home::get()
        .runtime
        .clone()
        .context("Session runtime directory is unavailable")?;
    let official = crate::steam::default_client_roots();
    tokio::task::spawn_blocking(move || cleanup(&config, &runtime, account.as_deref(), &official))
        .await?
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signout_clears_known_core_state_without_touching_progress_or_other_accounts() {
        let temp = tempfile::tempdir().unwrap();
        let config = super::super::standalone::RuntimeConfig {
            binary: temp.path().join("helper"),
            root: temp.path().join("runtime"),
            home: temp.path().join("home"),
        };
        let lock = temp.path().join("session");
        fs::create_dir(&lock).unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o700)).unwrap();
        for root in [
            &config.root.join("config"),
            &config.root.join("logs"),
            &config.root.join("userdata/123/remote"),
            &config.root.join("steamapps/shadercache"),
            &config.home.join("accounts/76561198000000000/.steam"),
            &config.home.join("accounts/76561198000000001/.steam"),
        ] {
            fs::create_dir_all(root).unwrap();
        }
        fs::write(
            config.root.join(".mygs-steam-runtime.json"),
            r#"{"manifest_version":1745623383}"#,
        )
        .unwrap();
        for file in [
            "config/config.vdf",
            "config/loginusers.vdf",
            "ssfn123",
            "logs/session.log",
            "userdata/123/remote/save",
            "steamapps/shadercache/shader",
        ] {
            fs::write(config.root.join(file), b"fixture").unwrap();
        }
        for id in ["76561198000000000", "76561198000000001"] {
            fs::write(
                config
                    .home
                    .join("accounts")
                    .join(id)
                    .join(".steam/registry.vdf"),
                b"fixture",
            )
            .unwrap();
        }
        fs::write(config.root.join("local.vdf"), br#""MachineUserConfigStore" { "Software" { "Valve" { "Steam" { "ConnectCache" { "saved" "secret" } } } } } "Other" "keep""#).unwrap();
        cleanup(&config, &lock, Some("76561198000000000"), &[]).unwrap();
        let local = crate::vdf::parse(&fs::read(config.root.join("local.vdf")).unwrap()).unwrap();
        assert_eq!(local.len(), 1);
        assert_eq!(local["Other"], "keep");
        for file in [
            "config/config.vdf",
            "config/loginusers.vdf",
            "ssfn123",
            "logs/session.log",
        ] {
            assert!(!config.root.join(file).exists());
        }
        assert!(config.root.join("userdata/123/remote/save").exists());
        assert!(config.root.join("steamapps/shadercache/shader").exists());
        assert!(
            config
                .home
                .join("accounts/76561198000000001/.steam/registry.vdf")
                .exists()
        );
        // Without a known account every one of our own homes is signed out, and only those.
        fs::create_dir_all(config.home.join("accounts/kept/.steam")).unwrap();
        fs::write(config.home.join("accounts/kept/.steam/registry.vdf"), b"x").unwrap();
        cleanup(&config, &lock, None, &[]).unwrap();
        let registry = |id: &str| {
            let home = config.home.join("accounts").join(id);
            home.join(".steam/registry.vdf").exists()
        };
        assert!(!registry("76561198000000001"));
        assert!(registry("kept"));
        assert!(config.root.join("userdata/123/remote/save").exists());
    }
    #[tokio::test]
    async fn a_custom_profile_cannot_clean_an_unrelated_default_runtime() {
        let root = tempfile::tempdir().unwrap();
        cleanup_for_profile(root.path(), "76561198000000000")
            .await
            .unwrap();
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }
    #[test]
    fn a_live_core_prevents_concurrent_cache_deletion() {
        let temp = tempfile::tempdir().unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let held = global_lock(temp.path()).unwrap();
        assert!(global_lock(temp.path()).is_err());
        drop(held);
        assert!(global_lock(temp.path()).is_ok());
    }
    fn fixture() -> (
        tempfile::TempDir,
        super::super::standalone::RuntimeConfig,
        PathBuf,
        PathBuf,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let config = super::super::standalone::RuntimeConfig {
            binary: temp.path().join("helper"),
            root: temp.path().join("runtime"),
            home: temp.path().join("home"),
        };
        let session = temp.path().join("session");
        let profile = temp.path().join("profile");
        for path in [&config.root, &session, &profile] {
            fs::create_dir(path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(
            config.root.join(".mygs-steam-runtime.json"),
            br#"{"manifest_version":1745623383}"#,
        )
        .unwrap();
        fs::write(
            config.root.join("local.vdf"),
            br#""Root" { "ConnectCache" { "account-a" "secret-a" "account-b" "secret-b" } }"#,
        )
        .unwrap();
        fs::create_dir(config.root.join("config")).unwrap();
        fs::write(config.root.join("config/config.vdf"), "credential").unwrap();
        fs::write(config.root.join("save.fixture"), "retained progress").unwrap();
        (temp, config, session, profile)
    }
    fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        fn visit(
            root: &Path,
            base: &Path,
            result: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
        ) {
            for entry in fs::read_dir(root).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().unwrap() == "mygs-steam-core.lock" {
                    continue;
                }
                if path.is_dir() {
                    visit(&path, base, result);
                } else {
                    result.insert(
                        path.strip_prefix(base).unwrap().into(),
                        fs::read(path).unwrap(),
                    );
                }
            }
        }
        let mut result = Default::default();
        visit(root, root, &mut result);
        result
    }
    #[test]
    fn startup_cleanup_requires_signed_out_and_free_core_and_is_idempotent() {
        let (temp, config, session, profile) = fixture();
        fs::write(profile.join("session.json"), "connected").unwrap();
        assert!(!cleanup_leftover(&config, &profile, &session, &[]).unwrap());
        fs::remove_file(profile.join("session.json")).unwrap();
        let held = global_lock(&session).unwrap();
        assert!(!cleanup_leftover(&config, &profile, &session, &[]).unwrap());
        drop(held);
        let mut expected = tree(temp.path());
        expected.remove(Path::new("runtime/local.vdf"));
        assert!(cleanup_leftover(&config, &profile, &session, &[]).unwrap());
        assert_eq!(tree(temp.path()), expected);
        assert!(!cleanup_leftover(&config, &profile, &session, &[]).unwrap());
        assert_eq!(tree(temp.path()), expected);
    }
    #[test]
    fn suspicious_local_state_is_refused_before_other_files_change() {
        let (temp, config, session, _) = fixture();
        let outside = temp.path().join("outside");
        fs::write(&outside, "untouched").unwrap();
        let local = config.root.join("local.vdf");
        fs::remove_file(&local).unwrap();
        std::os::unix::fs::symlink(&outside, &local).unwrap();
        let before = tree(temp.path());
        assert!(
            cleanup(&config, &session, Some("76561198000000000"), &[])
                .unwrap_err()
                .to_string()
                .contains("manual review")
        );
        assert_eq!(tree(temp.path()), before);
        fs::remove_file(&local).unwrap();
        fs::hard_link(&outside, &local).unwrap();
        assert!(cleanup(&config, &session, Some("76561198000000000"), &[]).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"untouched");
    }
    #[test]
    fn identity_and_owner_checks_protect_all_files() {
        let (temp, config, session, _) = fixture();
        fs::write(
            config.root.join(".mygs-steam-runtime.json"),
            br#"{"manifest_version":0}"#,
        )
        .unwrap();
        let before = tree(temp.path());
        assert!(cleanup(&config, &session, Some("76561198000000000"), &[]).is_err());
        assert_eq!(tree(temp.path()), before);
        let metadata = fs::metadata(config.root.join("local.vdf")).unwrap();
        assert!(check_login_metadata(&metadata, metadata.uid().wrapping_add(1)).is_err());
        assert_eq!(tree(temp.path()), before);
    }
    #[test]
    fn cleanup_rewrite_preserves_other_values_and_private_permissions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join("local.vdf"),
            br#""ConnectCache" { "a" "secret" } "Other" { "text" "a\\b\"c" }"#,
        )
        .unwrap();
        clean_local_login(root, read_local_login(root).unwrap()).unwrap();
        let data = crate::vdf::parse(&fs::read(root.join("local.vdf")).unwrap()).unwrap();
        assert_eq!(data["Other"]["text"], "a\\b\"c");
        assert_eq!(
            fs::metadata(root.join("local.vdf")).unwrap().mode() & 0o777,
            0o600
        );
    }
    #[test]
    fn malformed_utf8_is_left_unchanged_before_any_cache_removal() {
        let (temp, config, session, _) = fixture();
        fs::write(
            config.root.join("local.vdf"),
            b"\"ConnectCache\" {\"a\" \"secret\"} \"Other\" \"\xff\"",
        )
        .unwrap();
        let before = tree(temp.path());
        assert!(
            cleanup(&config, &session, Some("76561198000000000"), &[])
                .unwrap_err()
                .to_string()
                .contains("manual review")
        );
        assert_eq!(tree(temp.path()), before);
    }
}
