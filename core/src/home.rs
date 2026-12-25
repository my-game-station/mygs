//! The user's home and XDG base directories, resolved once per process. Every path taken from
//! HOME or XDG_* goes through here, so a test binary can pin them all to a temporary tree
//!  and no code path can reach the owner's real data.
use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Each directory is absolute or absent; a relative value in the environment counts as unset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    pub home: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub data: Option<PathBuf>,
    pub cache: Option<PathBuf>,
    pub runtime: Option<PathBuf>,
}

impl Home {
    pub fn home(&self) -> Result<&Path> {
        self.home.as_deref().context("Home directory unavailable")
    }
    pub fn config(&self) -> Result<&Path> {
        self.config.as_deref().context("Home directory unavailable")
    }
    pub fn data(&self) -> Result<&Path> {
        self.data.as_deref().context("Home directory unavailable")
    }
    pub fn cache(&self) -> Result<&Path> {
        self.cache.as_deref().context("Home directory unavailable")
    }
    pub fn runtime(&self) -> Result<&Path> {
        self.runtime
            .as_deref()
            .context("Session runtime directory unavailable")
    }

    fn from_env(var: impl Fn(&str) -> Option<OsString>) -> Self {
        let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let home = absolute("HOME");
        let under = |name: &str, fallback: &str| {
            absolute(name).or_else(|| home.as_ref().map(|h| h.join(fallback)))
        };
        Self {
            config: under("XDG_CONFIG_HOME", ".config"),
            data: under("XDG_DATA_HOME", ".local/share"),
            cache: under("XDG_CACHE_HOME", ".cache"),
            runtime: absolute("XDG_RUNTIME_DIR"),
            home,
        }
    }

    /// The pinned layout: the usual XDG directories under `base/home`, runtime `base/run`.
    fn under(base: &Path) -> Self {
        let home = base.join("home");
        Self {
            config: Some(home.join(".config")),
            data: Some(home.join(".local/share")),
            cache: Some(home.join(".cache")),
            runtime: Some(base.join("run")),
            home: Some(home),
        }
    }
}

/// The resolved directories, and the base they were pinned to, if any.
type Cell = OnceLock<(Home, Option<PathBuf>)>;
static HOME: Cell = OnceLock::new();
/// Carries a test's pin into its child processes. Only tests set it: the child is pinned to
/// this absolute base and takes HOME and XDG from its environment only inside it.
pub const PIN_VARIABLE: &str = "MYGS_TEST_HOME_PIN";

/// This process's directories: the environment's, read once, unless a test pinned them first.
pub fn get() -> &'static Home {
    let home = get_in(&HOME);
    // Adapters and builds get this home too; mygs-extension cannot depend on this crate.
    mygs_extension::adapter::set_home(home.home.clone());
    home
}

/// Whether a test pinned the directories (here or in a parent); then nothing may reach the
/// desktop session, the owner's store clients or the network either.
pub fn pinned() -> bool {
    base().is_some()
}

/// The base of the pin, if this process is pinned.
pub fn base() -> Option<&'static Path> {
    get();
    HOME.get().and_then(|(_, base)| base.as_deref())
}

/// Tests only: resolve every directory under `base` (created 0700). Refused once the
/// environment's directories were read, or when pinned to a different base.
#[doc(hidden)]
pub fn pin(base: &Path) -> Result<&'static Home> {
    let home = pin_in(&HOME, base)?;
    mygs_extension::adapter::set_home(home.home.clone());
    Ok(home)
}

/// The environment a pinned process gives its children so they stay pinned: its directories,
/// a session bus that does not exist and [`PIN_VARIABLE`]. Empty when not pinned.
pub fn pinned_env() -> Vec<(&'static str, OsString)> {
    let Some(base) = base() else {
        return Vec::new();
    };
    let home = get();
    let mut env: Vec<(&'static str, OsString)> = [
        ("HOME", &home.home),
        ("XDG_CONFIG_HOME", &home.config),
        ("XDG_DATA_HOME", &home.data),
        ("XDG_CACHE_HOME", &home.cache),
        ("MYGS_SESSION_DATA_HOME", &home.data),
    ]
    .into_iter()
    .filter_map(|(name, dir)| Some((name, dir.clone()?.into_os_string())))
    .collect();
    env.push((
        "DBUS_SESSION_BUS_ADDRESS",
        format!("unix:path={}", base.join("no-bus").display()).into(),
    ));
    env.push((PIN_VARIABLE, base.into()));
    env
}

fn get_in(cell: &Cell) -> &Home {
    &cell
        .get_or_init(|| resolve(|name| std::env::var_os(name)))
        .0
}

fn resolve(var: impl Fn(&str) -> Option<OsString>) -> (Home, Option<PathBuf>) {
    match var(PIN_VARIABLE)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(base) => {
            // Inside the pin the parent's choice holds; anything else falls back to the layout.
            // The runtime directory is the parent's to give (a test host's own), so it stays.
            let (given, layout) = (Home::from_env(&var), Home::under(&base));
            let inside = |given: Option<PathBuf>, layout: Option<PathBuf>| {
                given.filter(|dir| dir.starts_with(&base)).or(layout)
            };
            let home = Home {
                home: inside(given.home, layout.home),
                config: inside(given.config, layout.config),
                data: inside(given.data, layout.data),
                cache: inside(given.cache, layout.cache),
                runtime: given.runtime.or(layout.runtime),
            };
            (home, Some(base))
        }
        None => (Home::from_env(var), None),
    }
}

/// Refuses `path` in a pinned process when it lies in the environment's own config, data,
/// cache or runtime directory, outside the pin: the owner's real state, which a test never
/// opens, whatever root a caller passed in.
pub fn refuse_owner_path(path: &Path) -> Result<()> {
    let Some(base) = base() else {
        return Ok(());
    };
    if owner_path(path, &Home::from_env(|name| std::env::var_os(name)), base) {
        bail!(
            "{} is the owner's own state; a pinned test never uses it",
            path.display()
        );
    }
    Ok(())
}

fn owner_path(path: &Path, environment: &Home, base: &Path) -> bool {
    !path.starts_with(base)
        && [
            &environment.config,
            &environment.data,
            &environment.cache,
            &environment.runtime,
        ]
        .into_iter()
        .flatten()
        .any(|dir| path.starts_with(dir))
}

fn pin_in<'a>(cell: &'a Cell, base: &Path) -> Result<&'a Home> {
    ensure!(base.is_absolute(), "a pinned home needs an absolute base");
    let wanted = Home::under(base);
    for dir in [
        &wanted.home,
        &wanted.config,
        &wanted.data,
        &wanted.cache,
        &wanted.runtime,
    ]
    .into_iter()
    .flatten()
    {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let (home, pinned) = cell.get_or_init(|| (wanted, Some(base.to_owned())));
    ensure!(
        pinned.as_deref() == Some(base),
        "home was already resolved before the pin to {}",
        base.display()
    );
    Ok(home)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_rules_are_absolute_with_home_fallbacks() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        let home = Home::from_env(env(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_DATA_HOME", "relative"),
            ("XDG_RUNTIME_DIR", "/run/user/1"),
        ]));
        assert_eq!(home.home.as_deref(), Some(Path::new("/h")));
        assert_eq!(home.config.as_deref(), Some(Path::new("/c")));
        assert_eq!(home.data.as_deref(), Some(Path::new("/h/.local/share")));
        assert_eq!(home.cache.as_deref(), Some(Path::new("/h/.cache")));
        assert_eq!(home.runtime.as_deref(), Some(Path::new("/run/user/1")));
        let none = Home::from_env(env(&[("HOME", "rel")]));
        assert!(none.home.is_none() && none.config.is_none() && none.runtime.is_none());
        assert!(none.config().is_err());
    }

    #[test]
    fn a_pin_replaces_every_directory_without_touching_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let cell = Cell::new();
        let pinned = pin_in(&cell, dir.path()).unwrap();
        assert_eq!(get_in(&cell), pinned);
        assert_eq!(
            pinned.config.as_deref(),
            Some(dir.path().join("home/.config").as_path())
        );
        assert_eq!(
            pinned.runtime.as_deref(),
            Some(dir.path().join("run").as_path())
        );
        for name in [
            "home",
            "home/.config",
            "home/.local/share",
            "home/.cache",
            "run",
        ] {
            let mode = std::fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700, "{name}");
        }
        // The process environment is left alone: children get their own from the test.
        let real = std::env::var_os("HOME").map(PathBuf::from);
        assert_ne!(real, pinned.home);
        // The same base again is fine; a different one is refused.
        assert!(pin_in(&cell, dir.path()).is_ok());
        let other = tempfile::tempdir().unwrap();
        assert!(pin_in(&cell, other.path()).is_err());
    }

    #[test]
    fn a_pin_travels_to_children_through_one_variable() {
        let (home, base) = resolve(|name| (name == PIN_VARIABLE).then(|| "/pin".into()));
        assert_eq!(base.as_deref(), Some(Path::new("/pin")));
        assert_eq!(home.config.as_deref(), Some(Path::new("/pin/home/.config")));
        // The parent's directories hold inside the pin; one outside it never does.
        let (home, _) = resolve(|name| match name {
            PIN_VARIABLE => Some("/pin".into()),
            "HOME" => Some("/pin/own".into()),
            "XDG_DATA_HOME" => Some("/home/owner/.local/share".into()),
            "XDG_RUNTIME_DIR" => Some("/srv/test/run".into()),
            _ => None,
        });
        assert_eq!(home.home.as_deref(), Some(Path::new("/pin/own")));
        assert_eq!(home.config.as_deref(), Some(Path::new("/pin/own/.config")));
        assert_eq!(
            home.data.as_deref(),
            Some(Path::new("/pin/home/.local/share"))
        );
        assert_eq!(home.runtime.as_deref(), Some(Path::new("/srv/test/run")));
        let (_, base) = resolve(|name| (name == PIN_VARIABLE).then(|| "relative".into()));
        assert!(base.is_none());
    }

    #[test]
    fn owner_paths_are_the_environments_directories_outside_the_pin() {
        let environment = Home::from_env(|name| match name {
            "HOME" => Some("/home/owner".into()),
            "XDG_RUNTIME_DIR" => Some("/run/user/1000".into()),
            _ => None,
        });
        let base = Path::new("/home/owner/projects/tmp/pin");
        for owner in [
            "/home/owner/.config/mygs/store",
            "/home/owner/.local/share/mygs",
            "/run/user/1000/mygs-host",
        ] {
            assert!(owner_path(Path::new(owner), &environment, base), "{owner}");
        }
        for test in [
            "/home/owner/projects/tmp/pin/home/.config/mygs/store",
            "/srv/fixture/mygs/store",
        ] {
            assert!(!owner_path(Path::new(test), &environment, base), "{test}");
        }
    }

    #[test]
    fn a_pin_after_the_environment_was_read_is_refused() {
        let cell = Cell::new();
        get_in(&cell);
        let dir = tempfile::tempdir().unwrap();
        assert!(pin_in(&cell, dir.path()).is_err());
    }
}
