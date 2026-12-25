//! Stable, owner-only profile lifetime exclusion, independent of pairing writes.
use anyhow::{Context, Result, ensure};
use std::{
    fs::OpenOptions,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

pub struct ProfileOwner {
    _file: mygs_library::exclusive_lock::ExclusiveLock,
}
impl ProfileOwner {
    pub fn take(profile: &Path) -> Result<Self> {
        let uid = unsafe { libc::geteuid() };
        let mut current = PathBuf::new();
        for component in profile.components() {
            ensure!(
                !matches!(component, Component::ParentDir),
                "unsafe profile path"
            );
            current.push(component);
            let metadata = std::fs::symlink_metadata(&current)?;
            ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "unsafe profile directory"
            );
            let mode = metadata.permissions().mode();
            ensure!(
                mode & 0o022 == 0 || mode & 0o1000 != 0,
                "unsafe profile ancestor"
            );
        }
        let metadata = std::fs::symlink_metadata(profile)?;
        ensure!(
            metadata.uid() == uid && metadata.permissions().mode() & 0o777 == 0o700,
            "profile must be owner-only mode 0700"
        );
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(profile.join(".host.lock"))?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file()
                && metadata.uid() == uid
                && metadata.permissions().mode() & 0o777 == 0o600,
            "unsafe profile ownership lock"
        );
        let file = mygs_library::exclusive_lock::ExclusiveLock::try_new(file)
            .context("native host profile is already active")?;
        Ok(Self { _file: file })
    }
}
