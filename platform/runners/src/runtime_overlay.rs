//! Keep Proton's own launcher navigation on Wine Wayland.
use super::*;
use std::ffi::CString;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, symlink};
use std::sync::Once;

const STATE: &str = ".mygs-xalia";
const COMMENT: &str = "# there is no way to position toplevel surfaces dynamically in wayland";
const DISABLE: &str = r#"self.env["PROTON_USE_XALIA"] = "0""#;

fn patched(script: &str) -> Option<String> {
    let mut offset = 0;
    let mut expected_indent = None;
    for raw in script.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        let indent = &line[..line.len() - line.trim_start().len()];
        if expected_indent == Some(indent) && line.trim_start() == DISABLE {
            let mut result = script.to_owned();
            result.replace_range(
                offset + indent.len()..offset + line.len(),
                "pass  # MyGS keeps Xalia on Wine Wayland",
            );
            return Some(result);
        }
        expected_indent = (line.trim_start() == COMMENT).then_some(indent);
        offset += raw.len();
    }
    None
}

fn write(path: &Path, contents: &str, mode: u32) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(contents.as_bytes())?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.sync_all()?;
    Ok(())
}

fn matches_file(dir: &fs::File, name: &str, contents: &str, mode: u32) -> Result<bool> {
    let mut file = migration::child(dir, name.as_ref(), false)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.mode() & 0o7777 != mode || meta.len() != contents.len() as u64 {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes == contents.as_bytes())
}

pub(crate) fn prepare(runtime: &Path, root: &Path) -> Result<Option<PathBuf>> {
    let source = open_directory_no_symlinks(runtime)?;
    if fs::symlink_metadata(runtime.join("proton"))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let mut script = migration::child(&source, "proton".as_ref(), false)?;
    let metadata = script.metadata()?;
    ensure!(metadata.is_file(), "Invalid Proton script");
    let mut original = Vec::new();
    script.read_to_end(&mut original)?;
    let Some(contents) = std::str::from_utf8(&original).ok().and_then(patched) else {
        static NOTICE: Once = Once::new();
        NOTICE.call_once(|| {
            mygs_library::log::line(
                "runtime",
                "No matching Wine Wayland Xalia override, using unmodified Proton",
            )
        });
        return Ok(None);
    };
    ensure!(
        !root.starts_with(runtime),
        "Runtime overlays must be outside Proton"
    );
    let parent = create_directory_no_symlinks(root)?;
    // Concurrent recipe preparation must agree on the published directory.
    parent.lock()?;
    let owner = parent.metadata()?;
    // SAFETY: geteuid has no arguments or preconditions.
    ensure!(
        owner.uid() == unsafe { libc::geteuid() },
        "Foreign runtime overlays directory"
    );
    if owner.mode() & 0o7777 != 0o700 {
        parent.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    let name = format!(
        "{:x}",
        Sha256::digest(runtime.as_os_str().as_encoded_bytes())
    );
    let destination = root.join(&name);
    let mode = metadata.mode() & 0o777;
    let mut links = Vec::new();
    for entry in migration::directory_entries(&source)? {
        let entry = entry?.file_name();
        ensure!(entry != STATE, "Reserved runtime overlay filename");
        if entry != "proton" {
            links.push(entry);
        }
    }

    let state = format!(
        "version=1\nsha256={:x}\nlinks={}\n",
        Sha256::digest(&original),
        links.len()
    );
    let exists = match fs::symlink_metadata(&destination) {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && meta.uid() == owner.uid(),
                "Invalid runtime overlay directory"
            );
            let current = migration::child(&parent, name.as_ref(), true)?;
            if meta.mode() & 0o7777 == 0o700
                && matches_file(&current, STATE, &state, 0o600).unwrap_or(false)
                && matches_file(&current, "proton", &contents, mode).unwrap_or(false)
                && links.iter().all(|key| {
                    fs::read_link(destination.join(key)).is_ok_and(|p| p == runtime.join(key))
                })
            {
                return Ok(Some(destination));
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };

    // Pin staging to the verified parent even if an ancestor is renamed.
    let stage = tempfile::Builder::new()
        .prefix(".xalia-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(format!("/proc/self/fd/{}", parent.as_raw_fd()))?;
    write(&stage.path().join("proton"), &contents, mode)?;
    write(&stage.path().join(STATE), &state, 0o600)?;
    for key in links {
        symlink(runtime.join(&key), stage.path().join(key))?;
    }
    fs::File::open(stage.path())?.sync_all()?;

    // Plain rename cannot replace a populated directory. Exchange leaves the old
    // tree at the temporary name, where TempDir removes it without following links.
    let from = CString::new(stage.path().file_name().unwrap().as_encoded_bytes())?;
    let to = CString::new(name)?;
    let flags = if exists {
        libc::RENAME_EXCHANGE
    } else {
        libc::RENAME_NOREPLACE
    };
    let fd = parent.as_raw_fd();
    // SAFETY: both names are live C strings relative to the open parent.
    if unsafe { libc::renameat2(fd, from.as_ptr(), fd, to.as_ptr(), flags) } != 0 {
        return Err(std::io::Error::last_os_error()).context("Publishing Proton overlay");
    }
    parent.sync_all()?;
    Ok(Some(destination))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRIPT: &str = r#"#!/usr/bin/python3
if wayland:
            # It is not possible for winewayland to support xalia since
            # there is no way to position toplevel surfaces dynamically in wayland
            self.env["PROTON_USE_XALIA"] = "0"
else:
            self.env["PROTON_USE_XALIA"] = "0"
"#;

    fn fixture(runtime: &Path) -> Result<()> {
        fs::create_dir_all(runtime.join("files"))?;
        fs::create_dir(runtime.join("protonfixes"))?;
        fs::write(runtime.join("version"), "1")?;
        fs::write(
            runtime.join("toolmanifest.vdf"),
            r#""manifest" { "compatmanager_layer_name" "proton" }"#,
        )?;
        write(&runtime.join("proton"), SCRIPT, 0o751)
    }

    #[test]
    fn changes_only_the_wayland_assignment_and_reuses_then_replaces_the_overlay() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let runtime = temp.path().join("runtime");
        let root = temp.path().join("overlays");
        fixture(&runtime)?;
        let overlay = prepare(&runtime, &root)?.unwrap();
        let expected = SCRIPT.replacen(DISABLE, "pass  # MyGS keeps Xalia on Wine Wayland", 1);
        let copied = overlay.join("proton");
        assert_eq!(fs::read_to_string(&copied)?, expected);
        assert_eq!(fs::read_to_string(runtime.join("proton"))?, SCRIPT);
        assert_eq!(fs::metadata(&copied)?.mode() & 0o777, 0o751);
        assert_eq!(fs::metadata(overlay.join(STATE))?.mode() & 0o777, 0o600);
        for dir in [&root, &overlay] {
            assert_eq!(fs::metadata(dir)?.mode() & 0o777, 0o700);
        }
        for key in ["files", "protonfixes", "version", "toolmanifest.vdf"] {
            assert_eq!(fs::read_link(overlay.join(key))?, runtime.join(key));
        }
        let inode = fs::metadata(&overlay)?.ino();
        assert_eq!(prepare(&runtime, &root)?.unwrap(), overlay);
        assert_eq!(fs::metadata(&overlay)?.ino(), inode);
        fs::write(runtime.join("proton"), format!("{SCRIPT}# updated\n"))?;
        assert_eq!(prepare(&runtime, &root)?.unwrap(), overlay);
        assert_ne!(fs::metadata(&overlay)?.ino(), inode);
        assert_eq!(
            fs::read_to_string(copied)?,
            format!("{expected}# updated\n")
        );
        assert_eq!(fs::read_dir(&root)?.count(), 1);
        fs::remove_file(runtime.join("version"))?;
        prepare(&runtime, &root)?;
        assert!(!overlay.join("version").is_symlink());
        fs::write(runtime.join("proton"), DISABLE)?;
        assert!(prepare(&runtime, &root)?.is_none());
        Ok(())
    }

    #[test]
    fn refuses_symlinked_roots_and_script() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let runtime = temp.path().join("runtime");
        let root = temp.path().join("overlays");
        fixture(&runtime)?;
        let alias = temp.path().join("alias");
        symlink(&runtime, &alias)?;
        assert!(prepare(&alias, &root).is_err());
        symlink(temp.path(), &root)?;
        assert!(prepare(&runtime, &root).is_err());
        fs::remove_file(&root)?;
        fs::rename(runtime.join("proton"), runtime.join("original"))?;
        symlink("original", runtime.join("proton"))?;
        assert!(prepare(&runtime, &root).is_err());
        Ok(())
    }

    #[test]
    fn windows_launch_uses_overlay_and_leases_the_real_runtime() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        let store = EnvironmentStore::new(data.join("config"), data.into());
        let environment = store.create("fixture", WindowsArch::Win64)?;
        let manager = RuntimeManager::new(data.join("runtimes"));
        let package = manager.root.join("fixture");
        let runtime = package.join("tool");
        fixture(&runtime)?;
        let installed = Installed {
            id: "fixture".into(),
            kind: "proton".into(),
            version: "1".into(),
            executable: runtime.join("proton"),
        };
        fs::write(
            package.join("mygs-runtime.json"),
            serde_json::to_vec(&installed)?,
        )?;
        let runner = Runner {
            name: "fixture".into(),
            path: installed.executable,
            kind: RunnerKind::Proton,
            family: "proton".into(),
            version: installed.version,
            managed: true,
            id: Some(installed.id),
        };
        let umu = data.join("umu-run");
        write(&umu, "fixture", 0o700)?;
        let game = data.join("game.exe");
        fs::write(&game, "fixture")?;
        let libexec = data.join("libexec");
        fs::create_dir(&libexec)?;
        for name in ["myguardian", "mynav.exe"] {
            fs::write(libexec.join(name), "fixture")?;
        }
        let resolve = |context, mynav: bool| {
            crate::windows_launch::resolve_windows_launch(WindowsLaunchRequest {
                libexec: mynav.then(|| libexec.clone()),
                overlays_root: store.runtime_overlays(),
                executable: &game,
                args: &[],
                cwd: data,
                runner: &runner,
                environment: &environment,
                proton: Some(context),
                env: if mynav {
                    BTreeMap::from([("PROTON_ENABLE_WAYLAND".into(), "1".into())])
                } else {
                    BTreeMap::from([("PROTON_USE_XALIA".into(), "0".into())])
                },
                esync: true,
                fsync: true,
            })
        };
        let launch = |context| resolve(context, false);
        let context = ProtonContext::Umu {
            executable: &umu,
            game_id: "fixture",
            store: None,
        };
        let managed = resolve(context, true)?;
        assert!(!managed.env.contains_key("PROTON_USE_XALIA"));
        let direct = resolve(
            ProtonContext::Steam {
                client_root: data,
                library_roots: &[],
                app_id: "42",
            },
            true,
        )?;
        // The helper can disappear after both routes have resolved.
        fs::remove_file(libexec.join("mynav.exe"))?;
        assert!(!direct.env.contains_key("PROTON_USE_XALIA"));
        assert_ne!(direct.executable, runner.path);
        assert_eq!(
            direct.executable,
            Path::new(&managed.env["PROTONPATH"]).join("proton")
        );
        assert_eq!(
            fs::read_to_string(&direct.executable)?,
            patched(SCRIPT).unwrap()
        );
        let recipe = launch(context)?;
        assert_eq!(recipe.env["PROTON_USE_XALIA"], "0");
        let overlay = Path::new(&recipe.env["PROTONPATH"]);
        assert_eq!(overlay.parent().unwrap(), data.join("runtime-overlays"));
        assert_eq!(fs::read_link(overlay.join("files"))?, runtime.join("files"));
        let direct = launch(ProtonContext::Steam {
            client_root: data,
            library_roots: &[],
            app_id: "42",
        })?;
        assert_eq!(direct.executable, overlay.join("proton"));
        let held = manager.hold_for_launch(&recipe.executable, &recipe.args, &recipe.env)?;
        assert_eq!(held.raw_fds().len(), 1);
        assert!(manager.use_marked("fixture"));
        assert!(manager.lock_runtime_removal("fixture").is_err());
        drop(held);
        manager.lock_runtime_removal("fixture")?;
        fs::write(&runner.path, "plain")?;
        assert_eq!(Path::new(&launch(context)?.env["PROTONPATH"]), runtime);
        Ok(())
    }
}
