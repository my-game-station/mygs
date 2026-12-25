//! The game's `/dev` inside the device view helper: the namespace, the covered tmpfs and the
//! nodes shown in it.
use super::*;

/// The game's `/dev` inside the helper's namespace, with the handle to the real one.
///
/// The game runs as the helper's user, so it can rename and replace anything in its `/dev`.
/// The helper therefore binds shown nodes inside [`HIDDEN`], a tmpfs it writes through its own
/// handle (`hidden`) while the game sees it read-only (`shown`), and reaches the game's
/// `input` folder without following links: a folder the game swapped for a link is refused.
pub struct DevNamespace {
    real: std::os::fd::OwnedFd,
    dev: PathBuf,
    /// The game's `/dev`, the mount itself (the game cannot rename a mount point).
    root: std::os::fd::OwnedFd,
    hidden: std::os::fd::OwnedFd,
    shown: std::os::fd::OwnedFd,
}
/// Where a shown node is bound before its name appears: the game's `node` is a link to it.
pub(super) const HIDDEN: &str = ".mygs-nodes";
impl DevNamespace {
    fn source(&self, node: &str) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}/{node}", self.real.as_raw_fd()))
    }
    fn flat(node: &str) -> String {
        node.replace('/', "-")
    }
    /// The bound node through the read-only mount the game sees, which it cannot change.
    fn bound(&self, node: &str) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!(
            "/proc/self/fd/{}/{}",
            self.shown.as_raw_fd(),
            Self::flat(node)
        ))
    }
    /// The folder holding the game's name for `node` and that name, the folder opened
    /// without following a link.
    fn parent(&self, node: &str) -> Result<(std::os::fd::OwnedFd, CString)> {
        use std::os::fd::{AsRawFd, FromRawFd};
        let (folder, name) = node.rsplit_once('/').unwrap_or((".", node));
        let folder = CString::new(folder)?;
        let fd = unsafe {
            libc::openat(
                self.root.as_raw_fd(),
                folder.as_ptr(),
                libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        ensure!(
            fd >= 0,
            "open the folder of {node}: {}",
            std::io::Error::last_os_error()
        );
        Ok((
            unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) },
            CString::new(name)?,
        ))
    }
    /// Unbinds and removes `node`'s hidden node.
    fn unbind(&self, node: &str) -> Result<()> {
        use std::os::fd::AsRawFd;
        let path = c_path(&self.bound(node))?;
        if unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH | libc::UMOUNT_NOFOLLOW) } != 0 {
            let e = std::io::Error::last_os_error();
            ensure!(
                e.raw_os_error() == Some(libc::EINVAL),
                "unmount {node}: {e}"
            );
        }
        let flat = CString::new(Self::flat(node))?;
        if unsafe { libc::unlinkat(self.hidden.as_raw_fd(), flat.as_ptr(), 0) } != 0 {
            let e = std::io::Error::last_os_error();
            ensure!(
                e.kind() == std::io::ErrorKind::NotFound,
                "remove {node}: {e}"
            );
        }
        Ok(())
    }
    /// Sets up the game's `input` folder and [`HIDDEN`] in `dev`, the covered `/dev` whose
    /// real entries `real` holds. Runs before the game starts.
    pub(super) fn prepare(real: std::os::fd::OwnedFd, dev: PathBuf) -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let folder = |path: &Path| -> Result<std::os::fd::OwnedFd> {
            use std::os::fd::FromRawFd;
            let fd = unsafe {
                libc::open(
                    c_path(path)?.as_ptr(),
                    libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            ensure!(
                fd >= 0,
                "open {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            );
            Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
        };
        std::fs::DirBuilder::new()
            .mode(0o755)
            .create(dev.join("input"))?;
        let hidden = dev.join(HIDDEN);
        std::fs::DirBuilder::new().mode(0o755).create(&hidden)?;
        let (tmpfs, options) = (CString::new("tmpfs")?, CString::new("mode=0755")?);
        let target = c_path(&hidden)?;
        check(
            unsafe {
                libc::mount(
                    tmpfs.as_ptr(),
                    target.as_ptr(),
                    tmpfs.as_ptr(),
                    libc::MS_NOSUID | libc::MS_NOEXEC,
                    options.as_ptr().cast(),
                )
            },
            "mount the hidden nodes",
        )?;
        let writable = folder(&hidden)?;
        bind(&hidden, &hidden, false)?;
        for (flags, what) in [
            (
                libc::MS_REMOUNT
                    | libc::MS_BIND
                    | libc::MS_RDONLY
                    | libc::MS_NOSUID
                    | libc::MS_NOEXEC,
                "make the hidden nodes read-only",
            ),
            // A container the game starts in copies `/dev` as a slave: nodes bound here
            // after the start still reach it.
            (
                libc::MS_SHARED,
                "share the hidden nodes with the game's containers",
            ),
        ] {
            check(
                unsafe {
                    libc::mount(
                        std::ptr::null(),
                        target.as_ptr(),
                        std::ptr::null(),
                        flags,
                        std::ptr::null(),
                    )
                },
                what,
            )?;
        }
        Ok(Self {
            root: folder(&dev)?,
            shown: folder(&hidden)?,
            hidden: writable,
            real,
            dev,
        })
    }
}
pub(super) fn c_path(path: &Path) -> Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}
pub(super) fn check(rc: libc::c_int, what: &str) -> Result<()> {
    if rc != 0 {
        bail!("{what}: {}", std::io::Error::last_os_error());
    }
    Ok(())
}
pub(super) fn bind(source: &Path, target: &Path, recursive: bool) -> Result<()> {
    let flags = libc::MS_BIND | if recursive { libc::MS_REC } else { 0 };
    let (source, target) = (c_path(source)?, c_path(target)?);
    check(
        unsafe {
            libc::mount(
                source.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                flags,
                std::ptr::null(),
            )
        },
        "bind device entry",
    )
}
impl Nodes for DevNamespace {
    fn real(&self, node: &str) -> Option<u64> {
        use std::os::fd::AsRawFd;
        let name = CString::new(node).ok()?;
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(
                self.real.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        (rc == 0 && stat.st_mode & libc::S_IFMT == libc::S_IFCHR).then_some(stat.st_rdev)
    }
    fn expose(&mut self, node: &str, number: u64) -> Result<()> {
        use std::os::fd::AsRawFd;
        ensure!(emulator_node(node), "invalid controller node");
        let flat = CString::new(Self::flat(node))?;
        // Mode 0 until the bind: an early open by the game fails instead of reading a file.
        let fd = unsafe {
            libc::openat(
                self.hidden.as_raw_fd(),
                flat.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0,
            )
        };
        ensure!(
            fd >= 0,
            "create {node}: {}",
            std::io::Error::last_os_error()
        );
        unsafe { libc::close(fd) };
        if let Err(e) = bind(&self.source(node), &self.bound(node), false) {
            unsafe { libc::unlinkat(self.hidden.as_raw_fd(), flat.as_ptr(), 0) };
            return Err(e);
        }
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(
                self.shown.as_raw_fd(),
                flat.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if !(rc == 0 && stat.st_mode & libc::S_IFMT == libc::S_IFCHR && stat.st_rdev == number) {
            let _ = self.unbind(node);
            bail!("{node} changed while it was shown");
        }
        // The game's name appears only now, already the device: SDL's HIDAPI opens a hidraw
        // node once when it appears and never retries a failed open.
        let shown = c_path(&self.dev.join(HIDDEN).join(Self::flat(node)))?;
        let linked = self.parent(node).and_then(|(folder, name)| {
            check(
                unsafe { libc::symlinkat(shown.as_ptr(), folder.as_raw_fd(), name.as_ptr()) },
                "show the node",
            )
        });
        if let Err(e) = linked {
            // The name is not ours (the game made one): only the bound node goes.
            let _ = self.unbind(node);
            return Err(e);
        }
        Ok(())
    }
    fn withdraw(&mut self, node: &str) -> Result<()> {
        use std::os::fd::AsRawFd;
        ensure!(emulator_node(node), "invalid controller node");
        // The game's name first, so it never names an unbound node. A folder the game swapped
        // for a link is left alone; the bound node still goes.
        let unlinked = self.parent(node).and_then(|(folder, name)| {
            match unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) } {
                0 => Ok(()),
                _ => match std::io::Error::last_os_error() {
                    e if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    e => bail!("remove {node}: {e}"),
                },
            }
        });
        let unbound = self.unbind(node);
        unlinked.and(unbound)
    }
}

/// Enter a user and mount namespace and cover `/dev`. Must run single-threaded.
pub fn cover_dev() -> Result<DevNamespace> {
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::DirBuilderExt;
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    check(
        unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) },
        "create a user namespace",
    )?;
    std::fs::write("/proc/self/setgroups", "deny")?;
    std::fs::write("/proc/self/uid_map", format!("{uid} {uid} 1"))?;
    std::fs::write("/proc/self/gid_map", format!("{gid} {gid} 1"))?;
    let root = c_path(Path::new("/"))?;
    check(
        unsafe {
            libc::mount(
                std::ptr::null(),
                root.as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            )
        },
        "make mounts private",
    )?;
    // Opened inside the new namespace: bind mounts must come from this namespace's copy.
    let dev = c_path(Path::new("/dev"))?;
    let fd = unsafe {
        libc::open(
            dev.as_ptr(),
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    ensure!(fd >= 0, "open /dev: {}", std::io::Error::last_os_error());
    let real = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
    let source = |name: &str| {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}/{name}", real.as_raw_fd()))
    };
    let covered = PathBuf::from("/dev");
    let entries: Vec<_> = std::fs::read_dir("/dev")?
        .flatten()
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.file_type().ok()?)))
        .filter(|(name, _)| kept(name))
        .collect();
    let (tmpfs, options) = (CString::new("tmpfs")?, CString::new("mode=0755")?);
    check(
        unsafe {
            libc::mount(
                tmpfs.as_ptr(),
                dev.as_ptr(),
                tmpfs.as_ptr(),
                libc::MS_NOSUID,
                options.as_ptr().cast(),
            )
        },
        "cover /dev",
    )?;
    for (name, kind) in entries {
        let target = covered.join(&name);
        let source = source(&name);
        if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&source)?, &target)?;
        } else if kind.is_dir() {
            std::fs::DirBuilder::new().mode(0o755).create(&target)?;
            bind(&source, &target, true)?;
        } else {
            std::fs::File::create(&target)?;
            bind(&source, &target, false)?;
        }
    }
    for (link, to) in [
        ("fd", "/proc/self/fd"),
        ("stdin", "/proc/self/fd/0"),
        ("stdout", "/proc/self/fd/1"),
        ("stderr", "/proc/self/fd/2"),
    ] {
        std::os::unix::fs::symlink(to, covered.join(link))?;
    }
    let view = DevNamespace::prepare(real, covered)?;
    // Shared within this namespace only (its mounts were made private above): a container
    // the game starts in (Steam's bubblewrap, the audio bubble) copies `/dev` as a slave, so
    // an emulator bound after the start still reaches it.
    check(
        unsafe {
            libc::mount(
                std::ptr::null(),
                dev.as_ptr(),
                std::ptr::null(),
                libc::MS_SHARED,
                std::ptr::null(),
            )
        },
        "share /dev with the game's containers",
    )?;
    Ok(view)
}
