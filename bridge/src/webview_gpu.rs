//! The webview's GPU. A desktop whose monitors hang off the iGPU while an NVIDIA card sits
//! idle renders the app on the NVIDIA card through PRIME render offload.
use std::path::Path;
use std::sync::OnceLock;

const EGL_VENDOR: &str = "/usr/share/glvnd/egl_vendor.d/10_nvidia.json";
/// All three or none: one or two alone measured slower than none.
pub const ENV: [(&str, &str); 3] = [
    ("__NV_PRIME_RENDER_OFFLOAD", "1"),
    ("__GLX_VENDOR_LIBRARY_NAME", "nvidia"),
    ("__EGL_VENDOR_LIBRARY_FILENAMES", EGL_VENDOR),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Nvidia,
    UserSet,
    NoNvidia,
    NoEglVendor,
    /// A laptop: waking its dGPU for the launcher costs battery.
    Battery,
}

static CHOICE: OnceLock<Choice> = OnceLock::new();

/// `root` is `/` outside tests; `user_set` says whether a variable is already in the environment.
pub fn choose(root: &Path, user_set: impl Fn(&str) -> bool) -> Choice {
    if ENV.iter().any(|(name, _)| user_set(name)) {
        return Choice::UserSet;
    }
    let at = |path: &str| root.join(path.trim_start_matches('/'));
    if !at("/proc/driver/nvidia/version").exists() && !at("/sys/module/nvidia_drm").exists() {
        return Choice::NoNvidia;
    }
    if !at(EGL_VENDOR).is_file() {
        return Choice::NoEglVendor;
    }
    // A system battery has type Battery and no Device scope; a pad's or mouse's has scope Device.
    // Names vary (BAT0, BATT, CMB0, macsmc-battery), so the name alone misses some laptops.
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    let battery = std::fs::read_dir(at("/sys/class/power_supply"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            read(entry.path().join("type")).trim() == "Battery"
                && read(entry.path().join("scope")).trim() != "Device"
        });
    if battery {
        return Choice::Battery;
    }
    Choice::Nvidia
}

/// Call first in `main`, before GTK, WebKit or any other thread starts.
pub fn apply() -> Choice {
    *CHOICE.get_or_init(|| {
        let choice = choose(Path::new("/"), |name| std::env::var_os(name).is_some());
        if choice == Choice::Nvidia {
            for (name, value) in ENV {
                // SAFETY: called at the top of `main`, while this is the only thread.
                unsafe { std::env::set_var(name, value) };
            }
        }
        choice
    })
}

/// The log line for the choice `apply` made.
pub fn describe() -> String {
    format!(
        "webview GPU: {}",
        match CHOICE.get() {
            Some(Choice::Nvidia) => "NVIDIA (PRIME offload)",
            Some(Choice::UserSet) => "as the environment sets it",
            Some(Choice::Battery) => "default (battery present)",
            Some(Choice::NoEglVendor) => "default (no NVIDIA EGL vendor file)",
            Some(Choice::NoNvidia) | None => "default",
        }
    )
}

/// Variables a child must not inherit: the app's own choice for its webview, never the user's.
pub fn not_for_children() -> &'static [(&'static str, &'static str)] {
    if CHOICE.get() == Some(&Choice::Nvidia) {
        &ENV
    } else {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(files: &[&str], dirs: &[&str]) -> tempfile::TempDir {
        root_with(files, dirs, &[])
    }

    fn root_with(files: &[&str], dirs: &[&str], contents: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for dir in dirs {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        let empty = files.iter().map(|file| (*file, ""));
        for (file, text) in empty.chain(contents.iter().copied()) {
            let path = root.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    const VENDOR: &str = "usr/share/glvnd/egl_vendor.d/10_nvidia.json";

    #[test]
    fn a_desktop_with_the_nvidia_driver_renders_the_webview_on_it() {
        let unset = |_: &str| false;
        for driver in [
            root(&["proc/driver/nvidia/version", VENDOR], &[]),
            root(&[VENDOR], &["sys/module/nvidia_drm"]),
        ] {
            assert_eq!(choose(driver.path(), unset), Choice::Nvidia);
        }
        // Controller and mouse batteries are not a laptop's.
        let pads = root_with(
            &["proc/driver/nvidia/version", VENDOR],
            &[],
            &[
                (
                    "sys/class/power_supply/ps-controller-battery-1/type",
                    "Battery\n",
                ),
                (
                    "sys/class/power_supply/ps-controller-battery-1/scope",
                    "Device\n",
                ),
                ("sys/class/power_supply/AC/type", "Mains\n"),
            ],
        );
        assert_eq!(choose(pads.path(), unset), Choice::Nvidia);
    }

    #[test]
    fn without_driver_vendor_file_or_with_a_battery_nothing_is_set() {
        let unset = |_: &str| false;
        assert_eq!(choose(root(&[VENDOR], &[]).path(), unset), Choice::NoNvidia);
        assert_eq!(
            choose(root(&["proc/driver/nvidia/version"], &[]).path(), unset),
            Choice::NoEglVendor
        );
        for name in ["BAT0", "CMB0"] {
            let laptop = root_with(
                &["proc/driver/nvidia/version", VENDOR],
                &[],
                &[(&format!("sys/class/power_supply/{name}/type"), "Battery\n")],
            );
            assert_eq!(choose(laptop.path(), unset), Choice::Battery);
        }
    }

    #[test]
    fn any_of_the_three_already_set_leaves_the_environment_to_the_user() {
        let desktop = root(&["proc/driver/nvidia/version", VENDOR], &[]);
        for (name, _) in ENV {
            assert_eq!(choose(desktop.path(), |n| n == name), Choice::UserSet);
        }
    }
}
