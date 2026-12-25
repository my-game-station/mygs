//! The desktop and its host share one private append-only diagnostic file.
use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use mygs_library::log_file::ROTATE_BYTES;
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

fn private_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("log is not an owned regular file"));
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

fn open(path: &Path, rotate: bool) -> io::Result<File> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("no log directory"))?;
    fs::create_dir_all(directory)?;
    let metadata = directory.symlink_metadata()?;
    if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("log directory is not owned"));
    }
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    let open_file = |path: &Path| {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        private_file(&file)?;
        Ok::<_, io::Error>(file)
    };
    let file = open_file(path)?;
    let previous = path.with_extension("log.1");
    if previous.try_exists()? {
        private_file(
            &OpenOptions::new()
                .append(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&previous)?,
        )?;
    }
    if rotate && file.metadata()?.len() > ROTATE_BYTES {
        // The host rotates the same way while it runs (`mygs_library::log_file`).
        mygs_library::log_file::shift(path, mygs_library::log_file::KEEP)?;
        return open_file(path);
    }
    Ok(file)
}

/// On failure, stop trying for this process. Logging must never prevent startup.
pub fn sink(path: &Path, rotate: bool) -> Option<File> {
    if UNAVAILABLE.load(Ordering::Relaxed) {
        return None;
    }
    match open(path, rotate) {
        Ok(file) => {
            if !io::stderr().is_terminal()
                && std::env::var_os(crate::lifecycle::MANAGED_STDERR).is_none()
            {
                // Reopen desktop stderr after rotation as well as at initial startup.
                if unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) } < 0 {
                    UNAVAILABLE.store(true, Ordering::Relaxed);
                }
            }
            Some(file)
        }
        Err(_) => {
            UNAVAILABLE.store(true, Ordering::Relaxed);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn rotation_keeps_one_private_backup_and_append_file() {
        let data_home = tempfile::tempdir().unwrap();
        let path = data_home.path().join("mygs-desktop/host.log");
        let mut file = open(&path, false).unwrap();
        file.write_all(b"existing log").unwrap();
        file.set_len(ROTATE_BYTES + 1).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        let previous = path.with_extension("log.1");
        fs::write(&previous, "older backup").unwrap();
        let mut fresh = open(&path, true).unwrap();
        assert_eq!(fresh.metadata().unwrap().len(), 0);
        assert_eq!(fs::metadata(&previous).unwrap().len(), ROTATE_BYTES + 1);
        fresh.write_all(b"new log").unwrap();
        open(&path, true).unwrap().write_all(b" appended").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new log appended");
        for file in [&path, &previous] {
            assert_eq!(
                fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[test]
    fn log_links_are_refused_without_touching_target() {
        let data_home = tempfile::tempdir().unwrap();
        let target = data_home.path().join("target");
        fs::write(&target, "keep").unwrap();
        let path = data_home.path().join("mygs-desktop/host.log");
        fs::create_dir(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(open(&path, true).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "keep");
    }
}
