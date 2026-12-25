//! Every MyGS process a test starts runs pinned: `mygs_library::home` resolves inside a
//! temporary base, so it never reaches the owner's data, keyring, Steam client, Steam session
//! or the network. `hermetic_spawns.rs` fails on an `myhost` started any other way.
#![allow(dead_code)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Variables that send a store tool, the Steam runtime, the data home or the profile around
/// the pin. A test run refuses them; its children never get them.
pub const REDIRECTS: &[&str] = &[
    "MYGS_LEGENDARY_BINARY",
    "MYGS_GOGDL_BINARY",
    "MYGS_NILE_BINARY",
    "MYGS_STEAM_RUNTIME_BINARY",
    "MYGS_STEAM_RUNTIME_HOME",
    "MYGS_STEAM_RUNTIME_ROOT",
    "MYGS_STEAM_HELPER_BINARY",
    "MYGS_INSTANCE",
    "MYGS_SESSION_DATA_HOME",
];

/// Inherited from the developer's shell, these would put a child's directories or profile
/// outside its base: removed, a test sets its own after the pin.
const INHERITED: &[&str] = &[
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "MYGS_PROFILE_DIR",
];

/// The `myhost` binary, for an in-process host's `backend` (which pins its own children).
pub fn mygs_host_binary() -> PathBuf {
    env!("CARGO_BIN_EXE_myhost").into()
}

/// One base for the children of this test binary that need no base of their own.
pub fn shared_base() -> &'static Path {
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    BASE.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("mygs-pinned-")
            .tempdir()
            .unwrap()
            .keep()
            .canonicalize()
            .unwrap()
    })
}

/// What a pinned child gets: HOME `base/home` and runtime `base/run` (a test may set its own
/// inside `base` afterwards), no session bus and the pin itself.
fn pinned_env(base: &Path) -> (Vec<(&'static str, std::ffi::OsString)>, Vec<&'static str>) {
    for dir in ["home", "run"] {
        std::fs::create_dir_all(base.join(dir)).unwrap();
        std::fs::set_permissions(base.join(dir), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let set = vec![
        ("HOME", base.join("home").into()),
        ("XDG_RUNTIME_DIR", base.join("run").into()),
        (
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", base.join("no-bus").display()).into(),
        ),
        (mygs_library::home::PIN_VARIABLE, base.into()),
    ];
    let removed = REDIRECTS.iter().chain(INHERITED).copied().collect();
    (set, removed)
}

/// Pins a child process to `base`.
pub fn pinned_child<'a>(
    command: &'a mut std::process::Command,
    base: &Path,
) -> &'a mut std::process::Command {
    let (set, removed) = pinned_env(base);
    for name in removed {
        command.env_remove(name);
    }
    command.envs(set)
}

/// [`pinned_child`] for a tokio command.
pub fn pinned_child_async<'a>(
    command: &'a mut tokio::process::Command,
    base: &Path,
) -> &'a mut tokio::process::Command {
    let (set, removed) = pinned_env(base);
    for name in removed {
        command.env_remove(name);
    }
    command.envs(set)
}

/// `myhost` pinned to `base`.
pub fn mygs_host_in(base: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(mygs_host_binary());
    pinned_child(&mut command, base);
    command
}

/// `myhost` pinned to `base`, as a tokio command.
pub fn mygs_host_async_in(base: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(mygs_host_binary());
    pinned_child_async(&mut command, base);
    command
}

/// `myhost` pinned to this binary's shared base.
pub fn mygs_host() -> std::process::Command {
    mygs_host_in(shared_base())
}

/// `myhost` pinned to this binary's shared base, as a tokio command.
pub fn mygs_host_async() -> tokio::process::Command {
    mygs_host_async_in(shared_base())
}
