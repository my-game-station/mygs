//! Moving an installed game's folder. MyGS moves the bytes and Legendary only records
//! the new place (`legendary move --skip-move`), so a stop or a crash never leaves half a
//! game where Legendary looks for it.
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

/// The hidden folder a copy to another disk fills before it is renamed into place.
pub(crate) fn half_copy(target: &Path) -> Option<PathBuf> {
    let name = target.file_name()?.to_str()?;
    Some(target.parent()?.join(format!(".mygs-move-{name}")))
}

/// Moves `from` to `target`: a rename on one disk, else a copy into `half_copy` renamed into
/// place, then the old folder goes. `stopped` is asked between files; a stop removes the half
/// copy and keeps `from` whole. `progress` gets the copied fraction.
pub(crate) fn move_tree(
    from: &Path,
    target: &Path,
    stopped: &dyn Fn() -> bool,
    progress: &dyn Fn(f64),
) -> Result<()> {
    ensure!(
        std::fs::symlink_metadata(target).is_err(),
        "That folder already holds a folder with this name"
    );
    let parent = target.parent().context("Move destination is invalid")?;
    std::fs::create_dir_all(parent)?;
    match std::fs::rename(from, target) {
        Ok(()) => {
            progress(1.0);
            return Ok(());
        }
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {}
        Err(e) => return Err(e).context("The game folder could not be moved"),
    }
    let half = half_copy(target).context("Move destination is invalid")?;
    if std::fs::symlink_metadata(&half).is_ok() {
        std::fs::remove_dir_all(&half)?;
    }
    let total = mygs_store_contract::measure_tree(from).0.max(1);
    let mut done = 0;
    let copied = copy(from, &half, stopped, &mut |bytes| {
        done += bytes;
        progress((done as f64 / total as f64).min(1.0));
    })
    .and_then(|()| {
        ensure!(!stopped(), "Epic operation cancelled");
        std::fs::rename(&half, target)?;
        Ok(())
    });
    if let Err(error) = copied {
        let _ = std::fs::remove_dir_all(&half);
        return Err(error);
    }
    std::fs::remove_dir_all(from).context("The old game folder could not be removed")?;
    Ok(())
}

fn copy(
    from: &Path,
    to: &Path,
    stopped: &dyn Fn() -> bool,
    copied: &mut dyn FnMut(u64),
) -> Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    std::fs::create_dir(to)?;
    std::fs::set_permissions(to, meta.permissions())?;
    for entry in std::fs::read_dir(from)? {
        ensure!(!stopped(), "Epic operation cancelled");
        let entry = entry?;
        let (source, destination) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy(&source, &destination, stopped, copied)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&source)?, &destination)?;
        } else if kind.is_file() {
            copied(std::fs::copy(&source, &destination)?);
        } else {
            bail!("The game folder holds a file MyGS cannot move");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn game(root: &Path) -> PathBuf {
        let from = root.join("old/Game");
        std::fs::create_dir_all(from.join("bin")).unwrap();
        std::fs::write(from.join("bin/run"), "run").unwrap();
        std::fs::set_permissions(from.join("bin/run"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::os::unix::fs::symlink("bin/run", from.join("start")).unwrap();
        from
    }

    #[test]
    fn a_rename_moves_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let from = game(dir.path());
        let target = dir.path().join("new/Game");
        move_tree(&from, &target, &|| false, &|_| {}).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(target.join("bin/run")).unwrap(), b"run");
    }

    #[test]
    fn a_copy_keeps_links_and_modes_and_a_stop_keeps_the_old_folder() {
        let dir = tempfile::tempdir().unwrap();
        let from = game(dir.path());
        let target = dir.path().join("new/Game");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        let mut counted = 0;
        copy(&from, &half_copy(&target).unwrap(), &|| false, &mut |b| {
            counted += b
        })
        .unwrap();
        let half = half_copy(&target).unwrap();
        assert_eq!(counted, 3);
        assert_eq!(
            std::fs::read_link(half.join("start")).unwrap(),
            Path::new("bin/run")
        );
        let mode = std::fs::metadata(half.join("bin/run"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        std::fs::remove_dir_all(&half).unwrap();
        let stopped = copy(&from, &half, &|| true, &mut |_| {});
        assert!(stopped.is_err());
        assert!(from.join("bin/run").is_file());
        std::fs::create_dir_all(&target).unwrap();
        assert!(move_tree(&from, &target, &|| false, &|_| {}).is_err());
        assert!(from.join("bin/run").is_file());
    }
}
