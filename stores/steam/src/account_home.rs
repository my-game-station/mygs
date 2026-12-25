//! The managed core's home per verified account: its own login files and the `.steam`
//! links games use to find it. Game progress lives where its progress record says.
use super::RuntimeConfig;
use anyhow::{Result, ensure};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

fn private_directory(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "Steam save directory must be absolute");
    for ancestor in path.ancestors() {
        if let Ok(meta) = fs::symlink_metadata(ancestor) {
            ensure!(
                !meta.file_type().is_symlink(),
                "Steam save directory cannot follow symbolic links"
            );
        }
    }
    fs::create_dir_all(path)?;
    let meta = fs::metadata(path)?;
    ensure!(
        meta.uid() == unsafe { libc::geteuid() } && meta.is_dir(),
        "Steam save directory has another owner"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
/// `sdk64` points at the shim only once its stand-in is installed, so a home migrated before
/// the native refresh keeps Valve's library and never points games at a missing file.
fn sdk64_target(root: &Path) -> std::path::PathBuf {
    if root.join("native/sdk64/steamclient.so").exists() {
        root.join("native/sdk64")
    } else {
        root.join("linux64")
    }
}
/// Re-points an `sdk64` link between Valve's library and the shim. A link already at `new` is
/// left alone; a target other than the two known ones is the owner's and is refused.
fn migrate_sdk_link(link: &Path, root: &Path, new: &Path) -> Result<()> {
    let current = fs::read_link(link)?;
    if current == new {
        return Ok(());
    }
    ensure!(
        current == root.join("linux64") || current == root.join("native/sdk64"),
        "Steam account save links need repair; existing files were preserved"
    );
    // A unique staged name: another process may migrate the same home at once.
    let staged = tempfile::Builder::new()
        .prefix(".sdk64.")
        .make_in(link.parent().unwrap_or(Path::new(".")), |path| {
            std::os::unix::fs::symlink(new, path)
        })?;
    staged.persist(link).map_err(|error| error.error)?;
    Ok(())
}
impl RuntimeConfig {
    pub fn for_account(&self, steam_id: &str) -> Result<Self> {
        self.scoped_account(steam_id)
    }
    /// The account home is the core's own home; games keep their progress in the
    /// location their progress record names, so the app needs no review.
    pub fn for_account_for_app(&self, steam_id: &str, _app: &str) -> Result<Self> {
        self.scoped_account(steam_id)
    }
    pub(crate) fn create_account_for_migration(&self, steam_id: &str) -> Result<Self> {
        self.scoped_account(steam_id)
    }
    fn scoped_account(&self, steam_id: &str) -> Result<Self> {
        ensure!(
            steam_id.len() == 17
                && steam_id.bytes().all(|b| b.is_ascii_digit())
                && steam_id.parse::<u64>().is_ok(),
            "Steam save account is invalid"
        );
        private_directory(&self.home)?;
        let parent = self.home.join("accounts");
        private_directory(&parent)?;
        let home = parent.join(steam_id);
        private_directory(&home)?;
        let marker = home.join(".mygs-steam-account.json");
        match fs::symlink_metadata(&marker) {
            Ok(meta) => {
                ensure!(
                    meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= 1024,
                    "Steam account save identity needs review"
                );
                let value: serde_json::Value = serde_json::from_slice(&fs::read(&marker)?)?;
                ensure!(
                    value == serde_json::json!({"version":1,"steamId":steam_id}),
                    "Steam account save identity does not match"
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ensure!(
                    fs::read_dir(&home)?.next().is_none(),
                    "Existing unbound Steam saves need review before using this account"
                );
                use std::io::Write;
                let mut file = tempfile::NamedTempFile::new_in(&home)?;
                file.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o600))?;
                file.write_all(&serde_json::to_vec(
                    &serde_json::json!({"version":1,"steamId":steam_id}),
                )?)?;
                file.as_file().sync_all()?;
                file.persist_noclobber(&marker)?;
            }
            Err(error) => return Err(error.into()),
        }
        let steam = home.join(".steam");
        private_directory(&steam)?;
        for (name, suffix) in [
            ("root", ""),
            ("steam", ""),
            ("sdk32", "linux32"),
            ("sdk64", "sdk64"),
        ] {
            let target = match suffix {
                "" => self.root.clone(),
                "sdk64" => sdk64_target(&self.root),
                _ => self.root.join(suffix),
            };
            let link = steam.join(name);
            match fs::symlink_metadata(&link) {
                Ok(meta) if name == "sdk64" && meta.file_type().is_symlink() => {
                    migrate_sdk_link(&link, &self.root, &target)?
                }
                Ok(meta) => ensure!(
                    meta.file_type().is_symlink() && fs::read_link(&link)? == target,
                    "Steam account save links need repair; existing files were preserved"
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::os::unix::fs::symlink(target, link)?
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Self {
            binary: self.binary.clone(),
            root: self.root.clone(),
            home,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_content_no_longer_blocks_account_homes_and_stays_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let config = RuntimeConfig {
            binary: temp.path().join("helper"),
            root: temp.path().join("runtime"),
            home: temp.path().join("home"),
        };
        fs::create_dir_all(config.home.join(".local/share/Game")).unwrap();
        fs::write(
            config.home.join(".local/share/Game/save.dat"),
            b"old progress",
        )
        .unwrap();
        let account = "76561198000000000";
        let scoped = config.for_account_for_app(account, "123").unwrap();
        assert_eq!(scoped.home, config.home.join("accounts").join(account));
        assert_eq!(
            fs::read_link(scoped.home.join(".steam/sdk64")).unwrap(),
            config.root.join("linux64")
        );
        assert_eq!(
            fs::read(config.home.join(".local/share/Game/save.dat")).unwrap(),
            b"old progress"
        );
    }

    fn fixture() -> (tempfile::TempDir, RuntimeConfig, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let config = RuntimeConfig {
            binary: temp.path().join("helper"),
            root: temp.path().join("runtime"),
            home: temp.path().join("home"),
        };
        let account = "76561198000000000";
        let steam = config.for_account(account).unwrap().home.join(".steam");
        (temp, config, steam)
    }
    fn install_native(config: &RuntimeConfig) {
        fs::create_dir_all(config.root.join("native/sdk64")).unwrap();
        fs::write(config.root.join("native/sdk64/steamclient.so"), b"shim").unwrap();
    }
    #[test]
    fn the_link_waits_for_the_native_refresh() {
        // Link migration before the native refresh: the link stays at Valve's library.
        let (_temp, config, steam) = fixture();
        assert_eq!(
            fs::read_link(steam.join("sdk64")).unwrap(),
            config.root.join("linux64")
        );
        install_native(&config);
        config.for_account("76561198000000000").unwrap();
        assert_eq!(
            fs::read_link(steam.join("sdk64")).unwrap(),
            config.root.join("native/sdk64")
        );
    }
    #[test]
    fn a_shim_link_without_the_stand_in_returns_to_linux64() {
        let (_temp, config, steam) = fixture();
        fs::remove_file(steam.join("sdk64")).unwrap();
        std::os::unix::fs::symlink(config.root.join("native/sdk64"), steam.join("sdk64")).unwrap();
        config.for_account("76561198000000000").unwrap();
        assert_eq!(
            fs::read_link(steam.join("sdk64")).unwrap(),
            config.root.join("linux64")
        );
    }
    #[test]
    fn an_old_sdk64_link_moves_to_the_shim() {
        // Native refresh before link migration.
        let (_temp, config, steam) = fixture();
        install_native(&config);
        fs::remove_file(steam.join("sdk64")).unwrap();
        std::os::unix::fs::symlink(config.root.join("linux64"), steam.join("sdk64")).unwrap();
        config.for_account("76561198000000000").unwrap();
        assert_eq!(
            fs::read_link(steam.join("sdk64")).unwrap(),
            config.root.join("native/sdk64")
        );
        // Already migrated: nothing changes.
        config.for_account("76561198000000000").unwrap();
        assert_eq!(
            fs::read_link(steam.join("sdk64")).unwrap(),
            config.root.join("native/sdk64")
        );
    }
    #[test]
    fn a_foreign_sdk64_link_is_refused_and_kept() {
        let (temp, config, steam) = fixture();
        fs::remove_file(steam.join("sdk64")).unwrap();
        let foreign = temp.path().join("owner/linux64");
        std::os::unix::fs::symlink(&foreign, steam.join("sdk64")).unwrap();
        assert!(config.for_account("76561198000000000").is_err());
        assert_eq!(fs::read_link(steam.join("sdk64")).unwrap(), foreign);
        fs::remove_file(steam.join("sdk64")).unwrap();
        fs::create_dir(steam.join("sdk64")).unwrap();
        assert!(config.for_account("76561198000000000").is_err());
        assert!(steam.join("sdk64").is_dir());
    }
    #[test]
    fn sdk32_still_points_at_linux32() {
        let (_temp, config, steam) = fixture();
        assert_eq!(
            fs::read_link(steam.join("sdk32")).unwrap(),
            config.root.join("linux32")
        );
    }
}
