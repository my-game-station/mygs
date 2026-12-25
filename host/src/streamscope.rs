//! Streamscope, the MyGS compositor build, on the host's own screen: its `gamescopectl`
//! and the session a game runs in.
use std::path::{Path, PathBuf};

/// `gamescopectl` from the same build as the bundled compositor (`compositor` is its
/// `gamescope-mygs`), so its protocol matches the patched Gamescope.
pub fn control_tool(compositor: Option<PathBuf>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let tool = compositor?.with_file_name("gamescopectl");
    let meta = tool.metadata().ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(tool)
}

/// `gamescopectl` aimed at the session at `display` (`(GAMESCOPE_WAYLAND_DISPLAY,
/// XDG_RUNTIME_DIR)`); the caller adds the arguments.
pub fn command(tool: &Path, display: &(String, Option<String>)) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(tool);
    command
        .env("GAMESCOPE_WAYLAND_DISPLAY", &display.0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(runtime) = &display.1 {
        command.env("XDG_RUNTIME_DIR", runtime);
    }
    command
}

/// The Gamescope session the game runs in, read from `root` or a descendant (`root` is the
/// game's guardian; the compositor and the game run under it): that process's
/// `GAMESCOPE_WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR`. `outer` is a session the guardian itself
/// runs in (a desktop that is a Gamescope session), skipped. `proc` is `/proc` outside tests.
pub fn gamescope_display(
    proc: &Path,
    root: u32,
    outer: Option<&str>,
) -> Option<(String, Option<String>)> {
    for pid in crate::game_program::descendants(proc, root) {
        let Ok(environ) = std::fs::read(proc.join(pid.to_string()).join("environ")) else {
            continue;
        };
        let get = |name: &str| {
            environ
                .split(|byte| *byte == 0)
                .find_map(|var| std::str::from_utf8(var).ok()?.strip_prefix(name))
                .map(str::to_owned)
        };
        if let Some(display) =
            get("GAMESCOPE_WAYLAND_DISPLAY=").filter(|d| !d.is_empty() && Some(d.as_str()) != outer)
        {
            return Some((display, get("XDG_RUNTIME_DIR=")));
        }
    }
    None
}

/// Library names `ldd` reports as `not found`.
fn missing_libraries(ldd: &str) -> Vec<String> {
    ldd.lines()
        .filter(|line| line.contains("=> not found"))
        .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
        .collect()
}

/// Refuse a launch whose compositor cannot load its libraries (a system update changed one),
/// instead of the game ending with exit 127. `compositor` is the bundle's `gamescope-mygs`
/// wrapper, whose `streamscope` beside it is the program; any other compositor is checked
/// itself. A compositor `ldd` cannot read (a script, no `ldd`) is left to start as before.
pub async fn check_libraries(compositor: &Path) -> anyhow::Result<()> {
    let beside = compositor.with_file_name("streamscope");
    let program = if beside.is_file() {
        beside
    } else {
        compositor.to_path_buf()
    };
    let mut ldd = tokio::process::Command::new("ldd");
    ldd.arg(&program)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(10), ldd.output()).await
    else {
        return Ok(());
    };
    let missing = missing_libraries(&String::from_utf8_lossy(&out.stdout));
    if missing.is_empty() {
        return Ok(());
    }
    mygs_library::log::line(
        "host",
        &format!(
            "Streamscope needs repair: {} cannot load {}",
            program.display(),
            missing.join(", ")
        ),
    );
    Err(mygs_store_contract::StoreError::new(
        mygs_store_contract::ErrorCategory::Conflict,
        mygs_store_contract::codes::STREAMSCOPE_REPAIR,
        "This host needs MyGS reinstalled to repair Streamscope",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(proc: &Path, pid: u32, parent: u32, cmdline: &[u8], environ: &[u8]) {
        let dir = proc.join(pid.to_string());
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("stat"), format!("{pid} (a b) S {parent} 1 1 0")).unwrap();
        std::fs::write(dir.join("cmdline"), cmdline).unwrap();
        std::fs::write(dir.join("environ"), environ).unwrap();
    }

    #[test]
    fn the_gamescope_session_is_read_from_a_process_of_the_game() {
        let proc = tempfile::tempdir().unwrap();
        let proc = proc.path();
        // A desktop session that itself runs in Gamescope, with lower pids than the game.
        process(
            proc,
            5,
            1,
            b"x\0",
            b"GAMESCOPE_WAYLAND_DISPLAY=gamescope-outer\0",
        );
        process(
            proc,
            6,
            5,
            b"x\0",
            b"GAMESCOPE_WAYLAND_DISPLAY=gamescope-outer\0",
        );
        process(proc, 100, 6, b"x\0", b"HOME=/h\0");
        process(proc, 101, 100, b"x\0", b"HOME=/h\0DISPLAY=:0\0");
        assert_eq!(gamescope_display(proc, 100, None), None);
        process(
            proc,
            102,
            101,
            b"x\0",
            b"GAMESCOPE_WAYLAND_DISPLAY=gamescope-0\0XDG_RUNTIME_DIR=/run/user/1000\0",
        );
        assert_eq!(
            gamescope_display(proc, 100, None),
            Some(("gamescope-0".into(), Some("/run/user/1000".into())))
        );
        assert_eq!(gamescope_display(proc, 999, None), None);
        // A guardian that runs in the desktop's own Gamescope finds the game's session below it.
        assert_eq!(
            gamescope_display(proc, 6, Some("gamescope-outer")).map(|d| d.0),
            Some("gamescope-0".into())
        );
    }

    #[test]
    fn gamescopectl_comes_from_the_bundled_compositor_or_not_at_all() {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        let compositor = bin.path().join("gamescope-mygs");
        assert_eq!(control_tool(None), None);
        assert_eq!(control_tool(Some(compositor.clone())), None);
        let ctl = bin.path().join("gamescopectl");
        std::fs::write(&ctl, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&ctl, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(control_tool(Some(compositor)), Some(ctl));
    }

    #[test]
    fn ldd_not_found_lines_name_the_missing_libraries() {
        let ldd = "\tlinux-vdso.so.1 (0x1)\n\tlibdisplay-info.so.3 => not found\n\tlibc.so.6 => /usr/lib/libc.so.6 (0x2)\n\tlibavif.so.16 => not found\n";
        assert_eq!(
            missing_libraries(ldd),
            ["libdisplay-info.so.3", "libavif.so.16"]
        );
        assert!(missing_libraries("\tlibc.so.6 => /usr/lib/libc.so.6 (0x2)\n").is_empty());
    }

    #[tokio::test]
    async fn a_compositor_missing_a_library_is_refused_as_streamscope_repair() {
        let bin = tempfile::tempdir().unwrap();
        // ldd of a script fails; a compositor it cannot read starts as before.
        let wrapper = bin.path().join("gamescope-mygs");
        std::fs::write(&wrapper, "#!/bin/sh\n").unwrap();
        check_libraries(&wrapper).await.unwrap();
        // A program linked to a library that does not exist: the sysroot's own ld writes one.
        let Some(ld) = ["cc", "gcc"].into_iter().find(|cc| {
            std::process::Command::new(cc)
                .arg("--version")
                .output()
                .is_ok()
        }) else {
            return;
        };
        let lib = bin.path().join("libmygs-gone.so");
        let main = bin.path().join("main.c");
        std::fs::write(bin.path().join("gone.c"), "int gone(void){return 0;}\n").unwrap();
        std::fs::write(&main, "int gone(void);int main(void){return gone();}\n").unwrap();
        let built = std::process::Command::new(ld)
            .args(["-shared", "-fPIC", "-o"])
            .arg(&lib)
            .arg(bin.path().join("gone.c"))
            .status()
            .unwrap();
        assert!(built.success());
        let program = bin.path().join("streamscope");
        let built = std::process::Command::new(ld)
            .arg("-o")
            .arg(&program)
            .arg(&main)
            .arg(&lib)
            .status()
            .unwrap();
        assert!(built.success());
        check_libraries(&wrapper).await.unwrap();
        std::fs::remove_file(&lib).unwrap();
        let error = check_libraries(&wrapper).await.unwrap_err();
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap();
        assert_eq!(typed.code, mygs_store_contract::codes::STREAMSCOPE_REPAIR);
    }
}
