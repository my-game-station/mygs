//! A live registration owns an exclusive lease on its published inode.
//! A crash releases the lease even if the state file survives.
use crate::cli::Role;
use crate::single_instance::{current_lock, try_lock};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const REGISTERED: &[u8] = b"1 registered\n";

fn path() -> io::Result<PathBuf> {
    current_lock(Role::Tray)
        .map(|p| p.with_extension("icon"))
        .ok_or_else(|| io::Error::other("no tray runtime directory"))
}

fn private(meta: &std::fs::Metadata) -> bool {
    meta.is_file()
        && meta.uid() == unsafe { libc::geteuid() }
        && meta.nlink() == 1
        && meta.mode() & 0o777 == 0o600
}

fn publish_at(path: &Path) -> io::Result<File> {
    match path.symlink_metadata() {
        Ok(meta) if !private(&meta) => return Err(io::Error::other("unsafe tray state")),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing runtime directory"))?;
    let directory = mygs_runners::open_directory_no_symlinks(dir).map_err(io::Error::other)?;
    let metadata = directory.metadata()?;
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::other("unsafe tray runtime directory"));
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(REGISTERED)?;
    temp.as_file().sync_all()?;
    if !try_lock(temp.as_file())? {
        return Err(io::Error::other("tray state contention"));
    }
    let file = temp.persist(path).map_err(|e| e.error)?;
    directory.sync_all()?;
    Ok(file)
}

fn registered_at(path: &Path) -> io::Result<bool> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !private(&meta) || meta.len() != REGISTERED.len() as u64 {
        return Ok(false);
    }
    let mut bytes = [0; REGISTERED.len()];
    file.read_exact(&mut bytes)?;
    Ok(bytes == REGISTERED && !crate::single_instance::shared_probe(&file)?)
}

pub fn registered() -> bool {
    path().and_then(|p| registered_at(&p)).unwrap_or(false)
}

pub fn publish() -> io::Result<File> {
    publish_at(&path()?)
}

#[test]
fn registration_is_private_atomic_and_expires_on_disconnect() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.path().join("tray.icon");
    let lease = publish_at(&path).unwrap();
    assert!(registered_at(&path).unwrap());
    assert_eq!(lease.metadata().unwrap().mode() & 0o777, 0o600);
    drop(lease);
    // A program another test starts holds a copy of the lease until its exec.
    let gone = || !registered_at(&path).unwrap();
    let wait = || std::thread::sleep(std::time::Duration::from_millis(10));
    assert!((0..100).any(|_| gone() || {
        wait();
        false
    }));
    let next = publish_at(&path).unwrap();
    assert!(registered_at(&path).unwrap());
    let link = dir.path().join("link");
    symlink(&path, &link).unwrap();
    assert!(registered_at(&link).is_err());
    assert!(publish_at(&link).is_err());
    drop(next);
}

#[test]
fn refuses_linked_or_shared_runtime_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("private");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = dir.path().join("alias");
    symlink(&root, &link).unwrap();
    assert!(publish_at(&link.join("tray.icon")).is_err());
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o750)).unwrap();
    assert!(publish_at(&root.join("tray.icon")).is_err());
    assert!(!root.join("tray.icon").exists());
}
