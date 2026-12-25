//! Steam's provider identity around the shared game-content reader lease.
use anyhow::Result;
use mygs_library::content_lease::ContentLease;
use std::{
    os::fd::{AsRawFd, RawFd},
    path::{Path, PathBuf},
};

pub struct InstallationLease {
    lease: ContentLease,
    root: PathBuf,
    app: String,
}
impl InstallationLease {
    pub fn acquire(root: &Path, app: &str) -> Result<Self> {
        crate::valid_app(app)?;
        Ok(Self {
            lease: ContentLease::read(&root.join(format!("app-{app}.lock")))?,
            root: root.into(),
            app: app.into(),
        })
    }
    pub fn revalidate(&self, directory: &Path) -> Result<()> {
        crate::validate_installation(&self.root, &self.app, directory)
    }
    /// `revalidate` for the launch's frozen route (`validate_installation_for`).
    pub fn revalidate_for(&self, directory: &Path, backend: crate::policy::Backend) -> Result<()> {
        crate::validate_installation_for(&self.root, &self.app, directory, backend)
    }
    pub fn into_content(self) -> ContentLease {
        self.lease
    }
}
impl AsRawFd for InstallationLease {
    fn as_raw_fd(&self) -> RawFd {
        self.lease.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader},
        os::unix::{fs::PermissionsExt, process::CommandExt},
        process::{Command, Stdio},
    };
    fn private_root() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        root
    }
    fn writer_available(root: &Path, app: &str) -> bool {
        Command::new("flock")
            .args(["--nonblock", "--conflict-exit-code", "73"])
            .arg(root.join(format!("app-{app}.lock")))
            .arg("true")
            .status()
            .unwrap()
            .success()
    }
    /// A child another test thread forks holds a copy of every open lock until it execs, so a
    /// released lease may stay taken for a moment; wait for that, never for a real holder.
    fn writer_freed(root: &Path, app: &str) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !writer_available(root, app) {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        true
    }
    #[test]
    fn running_installation_blocks_only_its_own_exclusive_writer_until_all_holders_finish() {
        let root = private_root();
        let first = InstallationLease::acquire(root.path(), "620").unwrap();
        let guard = InstallationLease::acquire(root.path(), "620").unwrap();
        let other = InstallationLease::acquire(root.path(), "621").unwrap();
        drop(other);
        assert!(
            !writer_available(root.path(), "620"),
            "running game must block helper update/uninstall regardless of gaming-pause preference"
        );
        assert!(
            writer_freed(root.path(), "621"),
            "another game's transfer stays allowed"
        );
        drop(first);
        assert!(
            !writer_available(root.path(), "620"),
            "the guard must retain the lease after the parent handoff"
        );
        drop(guard);
        assert!(writer_freed(root.path(), "620"));
    }
    #[tokio::test]
    async fn active_mutation_refuses_game_preparation_without_waiting() {
        let root = private_root();
        let path = root.path().join("app-620.lock");
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap();
        fs::set_permissions(
            root.path().join("app-620.lock"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert!(InstallationLease::acquire(root.path(), "620").is_err());
        drop(file);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if InstallationLease::acquire(root.path(), "620").is_ok() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    struct OwnedChild(std::process::Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    #[test]
    fn inherited_kernel_lease_survives_parent_release_until_owned_child_exits() {
        let root = private_root();
        let lease = InstallationLease::acquire(root.path(), "620").unwrap();
        let fd = lease.as_raw_fd();
        let mut command = Command::new("python3");
        command
            .args([
                "-c",
                "import sys;print('ready',flush=True);sys.stdin.buffer.read()",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = OwnedChild(command.spawn().unwrap());
        let mut line = String::new();
        BufReader::new(child.0.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready");
        drop(lease);
        assert!(!writer_available(root.path(), "620"));
        drop(child.0.stdin.take());
        child.0.wait().unwrap();
        assert!(writer_freed(root.path(), "620"));
    }
    #[test]
    fn unsafe_lock_files_and_roots_are_refused() {
        let root = private_root();
        let target = root.path().join("other");
        fs::write(&target, b"unchanged").unwrap();
        std::os::unix::fs::symlink(&target, root.path().join("app-620.lock")).unwrap();
        assert!(InstallationLease::acquire(root.path(), "620").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"unchanged");
        fs::remove_file(root.path().join("app-620.lock")).unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(InstallationLease::acquire(root.path(), "620").is_err());
    }
}
