//! Reports the size of the game window for Follow the game.
//!
//! Install the directory next to `myhost` (`libexec/vulkan-layer/`): the shared
//! object and the manifest must stay together.
use anyhow::{Result, ensure};
use std::path::{Path, PathBuf};

pub const LAYER_NAME: &str = "VK_LAYER_MYGS_capture";
pub const LIBRARY: &str = "libVkLayer_MYGS_capture.so";
pub const MANIFEST: &str = "VkLayer_MYGS_capture.json";
/// The OpenGL twin (`layer/mygs_gl_capture.c`), preloaded into the game. The 64-bit build
/// sits beside the layer, the 32-bit one in `i386/`.
pub const GL_LIBRARY: &str = "libmygs_gl_capture.so";
pub const GL_LIBRARY_32: &str = "i386/libmygs_gl_capture.so";
/// Overrides the directory search (development, tests).
pub const DIR_ENV: &str = "MYGS_VULKAN_LAYER_DIR";

/// Directory holding the layer: `$MYGS_VULKAN_LAYER_DIR`, else `vulkan-layer/` beside
/// the running executable.
pub fn locate() -> Result<PathBuf> {
    let dir = match std::env::var_os(DIR_ENV) {
        Some(dir) => PathBuf::from(dir),
        None => std::env::current_exe()?
            .parent()
            .map(|p| p.join("vulkan-layer"))
            .unwrap_or_default(),
    };
    check(&dir)?;
    Ok(dir)
}

pub fn check(dir: &Path) -> Result<()> {
    ensure!(
        dir.is_absolute(),
        "Vulkan layer directory must be absolute: {}",
        dir.display()
    );
    for file in [LIBRARY, MANIFEST, GL_LIBRARY] {
        ensure!(
            dir.join(file).is_file(),
            "the MyGS Vulkan size-report layer is not installed ({} missing); install the vulkan-layer directory beside myhost",
            dir.join(file).display()
        );
    }
    Ok(())
}

/// `LD_PRELOAD` for the OpenGL size reporter: both builds, as Steam lists its overlay. The
/// loader skips the one of the other architecture (it prints a line and goes on). A game's
/// own `LD_PRELOAD` follows ours.
pub fn preload(dir: &Path, game: Option<&str>) -> String {
    let mut entries = vec![dir.join(GL_LIBRARY).display().to_string()];
    if dir.join(GL_LIBRARY_32).is_file() {
        entries.push(dir.join(GL_LIBRARY_32).display().to_string());
    }
    entries.extend(
        game.into_iter()
            .flat_map(|list| list.split([':', ' ']))
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned),
    );
    entries.join(":")
}

/// The layer directories: the 64-bit one, then `i386/` when the 32-bit layer was built.
pub fn layer_path(dir: &Path) -> String {
    let mut path = dir.display().to_string();
    if dir.join(LAYER_32_MANIFEST).is_file() {
        path.push(':');
        path.push_str(&dir.join("i386").display().to_string());
    }
    path
}

/// The 32-bit layer's manifest, for 32-bit Vulkan games.
pub const LAYER_32_MANIFEST: &str = "i386/VkLayer_MYGS_capture_32.json";

/// The reporters write the size the game presents to this file (`W H`), then
/// on a second line the program that draws it (the last part of its argv[0]).
pub const REPORT_ENV: &str = "MYGS_VK_REPORT";

/// Enable the Vulkan and OpenGL size reporters for a Streamscope game.
pub fn report_only_environment(dir: &Path, report: &Path) -> Vec<(String, String)> {
    let dir_text = dir.display().to_string();
    let report_dir = report
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    vec![
        ("MYGS_VK_SIZE_REPORT".into(), "1".into()),
        (REPORT_ENV.into(), report.display().to_string()),
        ("VK_ADD_IMPLICIT_LAYER_PATH".into(), layer_path(dir)),
        // The OpenGL library reports an OpenGL game's size the same way.
        ("LD_PRELOAD".into(), preload(dir, None)),
        ("PRESSURE_VESSEL_FILESYSTEMS_RO".into(), dir_text),
        ("PRESSURE_VESSEL_FILESYSTEMS_RW".into(), report_dir),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built() -> PathBuf {
        PathBuf::from(env!("OUT_DIR"))
            .ancestors()
            .map(|p| p.join("vulkan-layer"))
            .find(|p| p.is_dir())
            .expect("built layer")
    }

    #[test]
    fn build_places_library_and_manifest_together() {
        check(&built()).unwrap();
        let manifest: manifest_name::Manifest = manifest_name::parse(&built().join(MANIFEST));
        assert_eq!(manifest.name, LAYER_NAME);
    }

    #[test]
    fn report_environment_enables_size_reporting() {
        let dir = Path::new("/opt/mygs/vulkan-layer");
        let report = Path::new("/run/user/1000/mygs/report");
        let env: std::collections::BTreeMap<_, _> =
            report_only_environment(dir, report).into_iter().collect();
        assert_eq!(env["MYGS_VK_REPORT"], report.to_str().unwrap());
        assert_eq!(env["MYGS_VK_SIZE_REPORT"], "1");
        assert_eq!(env["VK_ADD_IMPLICIT_LAYER_PATH"], dir.to_str().unwrap());
        let built = built();
        let path = layer_path(&built);
        if built.join(LAYER_32_MANIFEST).is_file() {
            assert_eq!(
                path,
                format!("{}:{}", built.display(), built.join("i386").display())
            );
            let manifest: manifest_name::Manifest =
                manifest_name::parse(&built.join(LAYER_32_MANIFEST));
            assert_eq!(manifest.name, "VK_LAYER_MYGS_capture_32");
        } else {
            assert_eq!(path, built.display().to_string());
        }
        assert_eq!(env["PRESSURE_VESSEL_FILESYSTEMS_RW"], "/run/user/1000/mygs");
        assert_eq!(env["LD_PRELOAD"], preload(dir, None));
    }

    #[test]
    fn preload_lists_both_builds_before_the_game_s_own() {
        let dir = built();
        let both = preload(&dir, Some("/game/a.so /game/b.so"));
        let entries: Vec<_> = both.split(':').collect();
        assert_eq!(entries[0], dir.join(GL_LIBRARY).display().to_string());
        // The 32-bit build exists on a build machine with 32-bit glibc development files.
        let offset = usize::from(dir.join(GL_LIBRARY_32).is_file());
        assert_eq!(&entries[1 + offset..], ["/game/a.so", "/game/b.so"]);
        assert_eq!(
            preload(Path::new("/nowhere"), None),
            "/nowhere/libmygs_gl_capture.so"
        );
    }

    #[test]
    fn missing_layer_is_a_clear_error() {
        let error = check(Path::new("/nonexistent/vulkan-layer"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not installed"), "{error}");
    }

    // The manifest name must match the constant the host sets in VK_INSTANCE_LAYERS.
    mod manifest_name {
        pub struct Manifest {
            pub name: String,
        }
        pub fn parse(path: &std::path::Path) -> Manifest {
            let text = std::fs::read_to_string(path).unwrap();
            let after = text.split("\"name\"").nth(1).unwrap();
            let name = after.split('"').nth(1).unwrap().to_string();
            Manifest { name }
        }
    }
}
