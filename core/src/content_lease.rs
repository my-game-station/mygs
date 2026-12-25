//! Shared content leases coordinate game readers with provider mutation workers.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path},
};

pub struct ContentLease {
    file: File,
    exclusive: bool,
}
impl ContentLease {
    pub fn read(path: &Path) -> Result<Self> {
        Self::acquire(path, libc::LOCK_SH)
    }
    pub fn write(path: &Path) -> Result<Self> {
        Self::acquire(path, libc::LOCK_EX)
    }
    fn acquire(path: &Path, mode: libc::c_int) -> Result<Self> {
        let root = path
            .parent()
            .context("Content state directory is unavailable")?;
        ensure!(
            path.is_absolute()
                && path.as_os_str().len() <= 4096
                && !path
                    .components()
                    .any(|part| matches!(part, Component::ParentDir | Component::CurDir)),
            "Invalid Content state directory"
        );
        for ancestor in root.ancestors() {
            match fs::symlink_metadata(ancestor) {
                Ok(metadata) => ensure!(
                    !metadata.file_type().is_symlink(),
                    "Content state directory cannot follow symbolic links"
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if !root.try_exists()? {
            fs::create_dir_all(root)?;
            fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
        }
        let directory = fs::symlink_metadata(root)?;
        ensure!(
            directory.is_dir()
                && directory.uid() == unsafe { libc::geteuid() }
                && directory.permissions().mode() & 0o077 == 0,
            "Content state directory must be private and user-owned"
        );
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)
            .context("Content installation lease is unavailable")?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.permissions().mode() & 0o077 == 0
                && metadata.nlink() == 1,
            "Content installation lease must be a private regular file"
        );
        ensure!(
            unsafe { libc::flock(file.as_raw_fd(), mode | libc::LOCK_NB) } == 0,
            "This installation is in use. Close its game or finish the other operation before changing its files"
        );
        Ok(Self {
            file,
            exclusive: mode == libc::LOCK_EX,
        })
    }
}
impl Drop for ContentLease {
    fn drop(&mut self) {
        // A writer holds its lease alone, so unlock it explicitly (see `ExclusiveLock`). A
        // reader's lease passes to the game it runs, and unlocking would free the game's copy.
        if self.exclusive {
            let _ = self.file.unlock();
        }
    }
}
impl AsRawFd for ContentLease {
    fn as_raw_fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }
}
