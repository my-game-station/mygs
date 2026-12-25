//! Locate a separately licensed bundled compositor without changing system tools.
use std::path::{Path, PathBuf};
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
pub fn bundled_compositor() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        candidates.push(bin.join("../libexec/gamescope-pts/bin/gamescope-mygs"));
        candidates.push(bin.join("gamescope-mygs"));
    }
    // A source checkout; never in a release, which names no folder of its build machine.
    #[cfg(debug_assertions)]
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../local/runtime/gamescope-pts/bin/gamescope-mygs"),
    );
    candidates
        .into_iter()
        .find(|p| executable(p))
        .and_then(|p| p.canonicalize().ok())
}

/// Resolve the current packaged compositor at launch; keep custom executables explicit.
pub fn managed_compositor(configured: &Path, bundled: Option<PathBuf>) -> PathBuf {
    if configured == Path::new("gamescope")
        && let Some(binary) = bundled
    {
        return binary;
    }
    configured.to_owned()
}

#[cfg(test)]
mod compositor_tests {
    use super::*;

    #[test]
    fn the_bundle_replaces_only_the_plain_default() {
        let new = PathBuf::from("/fixture/package/libexec/gamescope-pts/bin/gamescope-mygs");
        let default = Path::new("gamescope");
        assert_eq!(managed_compositor(default, Some(new.clone())), new);
        assert_eq!(managed_compositor(default, None), default);
        let custom = Path::new("/custom/bin/gamescope-mygs");
        assert_eq!(managed_compositor(custom, Some(new)), custom);
    }
}
