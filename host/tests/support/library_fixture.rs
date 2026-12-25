//! Library fixture shared by the host_library and host_daemon tests: a Steam root with a
//! recipe, a local game and the reference adapter installed as extension `testemu`.
#![allow(dead_code)]
use anyhow::{Context, Result, ensure};
use mygs_extension::install::{Fetch, Installer, NotFound};
use mygs_extension::supervisor::Timeouts;
use mygs_host::host_library::LibraryInputs;
use mygs_library::sha256_hex;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

pub use super::pinned_host::*;

/// Pins this test process's home and XDG directories (`mygs_library::home`) to one temporary
/// tree, so no test reaches the owner's data, keyring or Steam. Call it before anything
/// resolves a path. A child started with [`pinned_child`] inherits its parent's pin.
pub fn hermetic_home() -> &'static Path {
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    BASE.get_or_init(|| {
        if let Some(base) = std::env::var_os(mygs_library::home::PIN_VARIABLE) {
            assert!(
                mygs_library::home::pinned(),
                "the inherited pin did not hold"
            );
            return PathBuf::from(base);
        }
        for name in REDIRECTS {
            assert!(
                std::env::var_os(name).is_none(),
                "{name} is set: it redirects the tests around their temporary home; unset it"
            );
        }
        let base = tempfile::Builder::new()
            .prefix("mygs-hermetic-")
            .tempdir()
            .unwrap()
            .keep()
            .canonicalize()
            .unwrap();
        mygs_library::home::pin(&base).expect("pin the test home before any path is resolved");
        base
    })
}

/// The default extension installer without its network, for every test host.
pub fn offline_installer() -> mygs_host::host_daemon::extensions::InstallerConfig {
    mygs_host::host_daemon::extensions::InstallerConfig {
        fetch: std::sync::Arc::new(Offline),
        ..Default::default()
    }
}

/// A `Fetch` with no network: the default installer of the test hosts.
pub struct Offline;
impl Fetch for Offline {
    fn bytes(&self, _url: &str, _limit: u64) -> Result<Vec<u8>> {
        anyhow::bail!("no network in tests")
    }
    fn file(&self, _url: &str, _dest: &Path, _limit: u64) -> Result<()> {
        anyhow::bail!("no network in tests")
    }
}

/// The reference adapter, built from mygs-extension into its own target dir (cargo holds the
/// main target dir lock while tests run).
pub fn adapter() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| fixture_bin("mygs-test-adapter", "MYGS_TEST_ADAPTER_BINARY"))
}

/// The protocol 3 store-type test adapter, built like `adapter`.
pub fn store_adapter() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| fixture_bin("mygs-test-store-adapter", "MYGS_TEST_STORE_ADAPTER_BINARY"))
}

fn fixture_bin(name: &str, env: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(env).map(PathBuf::from) {
        assert!(
            path.is_absolute() && path.is_file(),
            "invalid fixture adapter"
        );
        return path;
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let target = workspace.join("target/host-library-adapter");
    let status = Command::new(env!("CARGO"))
        .args([
            "build",
            "--quiet",
            "-p",
            "mygs-extension",
            "--bin",
            name,
            "--manifest-path",
        ])
        .arg(workspace.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success(), "cannot build {name}");
    target.join("debug").join(name)
}

/// Every URL maps to `<dir>/<path>/_` (same scheme as the mygs-extension install tests).
pub struct DirFetch(pub PathBuf);
impl Fetch for DirFetch {
    fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let path = self
            .0
            .join(
                url.strip_prefix("fixture://")
                    .context("not a fixture url")?,
            )
            .join("_");
        let b = match fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NotFound.into()),
            r => r?,
        };
        ensure!(b.len() as u64 <= limit, "too large");
        Ok(b)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()> {
        fs::write(dest, self.bytes(url, limit)?)?;
        Ok(())
    }
}

pub fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

pub fn chmod(p: &Path, mode: &str) {
    assert!(
        Command::new("chmod")
            .arg(mode)
            .arg(p)
            .status()
            .unwrap()
            .success()
    );
}

pub const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-png";
pub const SVG: &[u8] =
    b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><path d=\"M0 0h1v1z\"/></svg>";
pub const JPEG: &[u8] = b"\xff\xd8\xff\xe0fake-jpeg";

/// The manifest of test extension `id` at `version`, without channels.
pub fn test_manifest(id: &str, version: &str) -> String {
    format!(
        "id = \"{id}\"\nname = \"Test\"\nversion = \"{version}\"\nlicense = \"MIT\"\nprotocol = 2\nroles = [\"emulator\"]\n\
        adapter = \"bin/adapter\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n\
        [install.release]\nasset = \"{id}-{{version}}-{{arch}}.tar.zst\"\nsha256_asset = \"{{asset}}.sha256\"\n"
    )
}

/// Publish the manifest of `id` with `channels` (`[[channels]]` tables) at tag `v<version>`,
/// where the host reads an emulator's channels from.
pub fn publish_channels(dir: &Path, id: &str, version: &str, channels: &str) {
    put(
        &dir.join(format!("fx-{id}/gh")),
        &format!("raw/o/r/v{version}/myextension.toml/_"),
        format!("{}{channels}", test_manifest(id, version)).as_bytes(),
    );
}

/// Publish extension `id` at `version` (the reference adapter) as a fake GitHub repository
/// `o/r` under `<dir>/fx-<id>/gh`; returns that folder.
pub fn publish_extension(dir: &Path, id: &str, version: &str) -> PathBuf {
    publish_release(dir, id, version, SHA, false)
}

/// `publish_extension` with its own commit and pre-release flag. Each call adds the release
/// to the repository's release list as the newest one.
pub fn publish_release(
    dir: &Path,
    id: &str,
    version: &str,
    sha: &str,
    prerelease: bool,
) -> PathBuf {
    let manifest = test_manifest(id, version);
    publish_package(dir, id, version, sha, prerelease, &manifest, adapter())
}

/// A release of a protocol 3 store extension, with the store test adapter.
pub fn publish_store_release(dir: &Path, id: &str, version: &str) -> PathBuf {
    let manifest = test_manifest(id, version)
        .replace("protocol = 2", "protocol = 3")
        .replace("roles = [\"emulator\"]", "roles = [\"store\"]");
    publish_package(dir, id, version, SHA, false, &manifest, store_adapter())
}

fn publish_package(
    dir: &Path,
    id: &str,
    version: &str,
    sha: &str,
    prerelease: bool,
    manifest: &str,
    adapter: &Path,
) -> PathBuf {
    let work = dir.join(format!("fx-{id}"));
    let gh = work.join("gh");
    put(
        &gh,
        &format!("api/repos/o/r/commits/v{version}/_"),
        format!("{{\"sha\":\"{sha}\"}}").as_bytes(),
    );
    put(
        &gh,
        &format!("raw/o/r/{sha}/myextension.toml/_"),
        manifest.as_bytes(),
    );
    let tree = work.join("tree");
    put(&tree, "myextension.toml", manifest.as_bytes());
    put(&tree, "bin/adapter", &fs::read(adapter).unwrap());
    chmod(&tree.join("bin/adapter"), "755");
    for asset in ["i.png", "l.png", "b.svg"] {
        put(&tree, asset, b"x");
    }
    for icon in ["icons/cheats.svg", "icons/video.svg"] {
        put(&tree, icon, SVG);
    }
    let name = format!("{id}-{version}-{}.tar.zst", std::env::consts::ARCH);
    let pkg = work.join("pkg.tar.zst");
    assert!(
        Command::new("tar")
            .args(["--zstd", "-cf"])
            .arg(&pkg)
            .arg("-C")
            .arg(&tree)
            .arg(".")
            .status()
            .unwrap()
            .success()
    );
    let bytes = fs::read(&pkg).unwrap();
    let sum: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    put(&gh, &format!("dl/{name}/_"), &bytes);
    put(
        &gh,
        &format!("dl/{name}.sha256/_"),
        format!("{sum}  {name}\n").as_bytes(),
    );
    let release = json!({"tag_name": format!("v{version}"), "prerelease": prerelease, "assets": [
        {"name": name, "browser_download_url": format!("fixture://dl/{name}"), "size": bytes.len()},
        {"name": format!("{name}.sha256"), "browser_download_url": format!("fixture://dl/{name}.sha256"), "size": 100}
    ]});
    if !prerelease {
        put(
            &gh,
            "api/repos/o/r/releases/latest/_",
            release.to_string().as_bytes(),
        );
    }
    // The list: newest first, each a minute after the one before.
    let list_path = gh.join("api/repos/o/r/releases?per_page=100/_");
    let mut list: Vec<serde_json::Value> = fs::read(&list_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    list.retain(|r| r["tag_name"] != format!("v{version}"));
    let minute = list.len();
    let mut entry = release.clone();
    entry["draft"] = json!(false);
    entry["published_at"] = json!(format!("2026-11-01T00:{minute:02}:00Z"));
    entry["html_url"] = json!(format!("https://github.com/o/r/releases/tag/v{version}"));
    put(
        &gh,
        &format!("api/repos/o/r/releases/tags/v{version}/_"),
        entry.to_string().as_bytes(),
    );
    list.insert(0, entry);
    put(
        &gh,
        "api/repos/o/r/releases?per_page=100/_",
        serde_json::to_string(&list).unwrap().as_bytes(),
    );
    gh
}

/// An installer reading the fake GitHub published by `publish_extension`.
pub fn fixture_installer(root: PathBuf, gh: PathBuf) -> Installer<DirFetch> {
    let mut i = Installer::github(root, DirFetch(gh));
    i.api = "fixture://api".into();
    i.raw = "fixture://raw".into();
    i.download_prefix = "fixture://".into();
    i
}

/// Install extension `id` 1.0.0 (the reference adapter) under `<dir>/extensions` through `Installer`.
pub fn install_extension(dir: &Path, id: &str) -> PathBuf {
    let gh = publish_extension(dir, id, "1.0.0");
    let root = dir.join("extensions");
    let i = fixture_installer(root.clone(), gh);
    let data = i.data_dir(id);
    fs::create_dir_all(&data).unwrap();
    chmod(&data, "700");
    fs::write(data.join("version"), "1.0.0").unwrap();
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    root
}

pub const PS5: &str = "abababababababababababababababababababababababababababababababab";

pub struct Fixture {
    pub _dir: tempfile::TempDir,
    pub base: PathBuf,
    pub data: PathBuf,
    pub inputs: LibraryInputs,
}

impl Fixture {
    pub fn standard_support(&self, target: &str, standard: serde_json::Value) {
        put(
            &self.data,
            &format!("standard/{target}.json"),
            standard.to_string().as_bytes(),
        );
    }
}

pub fn steam_manifest(root: &Path, app: &str, name: &str) {
    fs::create_dir_all(root.join("steamapps/common").join(name)).unwrap();
    put(root, &format!("steamapps/appmanifest_{app}.acf"),
        format!("\"AppState\" {{ \"appid\" \"{app}\" \"name\" \"{name}\" \"installdir\" \"{name}\" \"StateFlags\" \"4\" }}").as_bytes());
}

pub fn fixture() -> Fixture {
    hermetic_home();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    // Steam root with one recipe-owned game, one without a recipe, and cache art.
    let steam = base.join("Steam");
    steam_manifest(&steam, "620", "Portal 2");
    steam_manifest(&steam, "268910", "Cuphead");
    let portal = steam.join("steamapps/common/Portal 2");
    put(&portal, "portal2.sh", b"#!/bin/sh\n");
    chmod(&portal.join("portal2.sh"), "755");
    put(
        &steam,
        "appcache/librarycache/620/library_600x900.jpg",
        JPEG,
    );
    put(&steam, "appcache/librarycache/620_library_hero.jpg", PNG);
    let recipes = base.join("recipes.json");
    fs::write(&recipes, json!({"620": {"executable": portal.join("portal2.sh"), "args": ["-novid"], "cwd": portal,
        "env": {"SteamAppId": "620"}, "stream_env": {"SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT": "0x054c/0x0ce6"},
        "process_visibility": "host_steam"}}).to_string()).unwrap();
    let ini = base.join("Kyty.ini");
    fs::write(&ini, format!(
        "[GlobalConfiguration]\nsteam_roots=/ignored\n\n[Launcher]\ngame_dirs=/nowhere\nsteam_recipes={}\nsteam_roots={}\n",
        recipes.display(), steam.display()
    )).unwrap();
    // One local game.
    put(&base, "doom/doom", b"#!/bin/sh\n");
    chmod(&base.join("doom/doom"), "755");
    let local = base.join("local-games.json");
    fs::write(&local, json!({"games": [{"key": "doom", "name": "Doom", "executable": base.join("doom/doom"), "cwd": base.join("doom")}]}).to_string()).unwrap();
    // The extension and its games.
    let extensions = install_extension(&base, "testemu");
    let data = extensions.join("testemu/data");
    put(&data, "games/a.rom", b"A");
    put(&data, &format!("games/{PS5}.rom"), b"PS5");
    put(&data, "games/astro.png", PNG);
    put(&data, &format!("games/{PS5}.json"), json!({"platform": "ps5", "title": "Astro Bot",
        "identity": {"scheme": "ps5-title", "value": "PPSA01325"}, "icon": data.join("games/astro.png"),
        "version": "01.002.000", "badges": ["cheats"]}).to_string().as_bytes());
    put(&data, "games/portal.rom", b"P");
    put(
        &data,
        "games/portal.json",
        json!({"title": "Portal 2 (test)", "identity": {"scheme": "steam-app", "value": "620"}})
            .to_string()
            .as_bytes(),
    );
    put(&data, "games/bad.rom", b"B");
    put(
        &data,
        "games/bad.json",
        json!({"cover": "/etc/passwd"}).to_string().as_bytes(),
    );
    // A wrongly typed field: this entry is rejected, the others load.
    put(&data, "games/worse.rom", b"W");
    put(
        &data,
        "games/worse.json",
        json!({"installed": "yes"}).to_string().as_bytes(),
    );
    let inputs = LibraryInputs {
        launcher_ini: ini,
        local_games: local,
        extensions,
        data_home: base.join("data"),
    };
    Fixture {
        _dir: dir,
        base,
        data,
        inputs,
    }
}

pub fn jobs_fixture() -> Fixture {
    let f = fixture();
    put(&f.data, "mode", b"jobs");
    put(&f.base, "deny-fixture-launch", b"");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_myguardian"), f.base.join("myguardian"))
        .unwrap();
    f
}

pub fn job_config(f: &Fixture, config: serde_json::Value) {
    put(&f.data, "job-config.json", config.to_string().as_bytes());
}

pub fn job_plans(f: &Fixture) -> Vec<serde_json::Value> {
    fs::read_to_string(f.data.join("job-plans.jsonl"))
        .unwrap_or_default()
        .split_inclusive('\n')
        // The adapter may still be writing the last line.
        .filter(|line| line.ends_with('\n'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// No backoff: a failed adapter is retried on the next reload, so tests never wait.
pub fn timeouts() -> Timeouts {
    Timeouts {
        call: Duration::from_secs(5),
        library: Duration::from_secs(5),
        describe: Duration::from_secs(5),
        idle: Duration::ZERO,
        backoff: Duration::ZERO,
    }
}

pub fn ext_id(id: &str) -> String {
    sha256_hex(&format!("testemu/{id}"))
}

pub fn rom_hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Isolate source routing prerequisites in a child process. No test may rely on
/// an installed Steam client or account in the developer's HOME or PATH.
pub fn isolated_steam_client(test: &str) -> bool {
    isolated_steam_client_checked(test, |_| {})
}

pub fn isolated_steam_client_checked(test: &str, inspect: impl FnOnce(&str)) -> bool {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::time::Instant;
    if std::env::var("MYGS_TEST_STEAM_CLIENT_CASE").ok().as_deref() == Some(test) {
        let expected = PathBuf::from(std::env::var_os("MYGS_TEST_STEAM_COMMAND").unwrap());
        assert_eq!(
            mygs_store_steam::policy::installed_command()
                .unwrap()
                .executable,
            expected
        );
        return false;
    }
    // Build with the parent's toolchain and pass the exact binary to the fresh
    // HOME child. The child never needs the owner's Rust/Cargo configuration.
    let adapter = adapter();
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bin = temp.path().join("bin");
    for path in [&home, &bin] {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for name in [
        "chmod", "tar", "zstd", "sleep", "env", "python3", "sh", "setsid",
    ] {
        let tool = Path::new("/usr/bin").join(name);
        assert!(tool.is_file(), "fixture dependency unavailable: {name}");
        std::os::unix::fs::symlink(tool, bin.join(name)).unwrap();
    }
    let steam = bin.join("steam");
    fs::write(&steam, b"#!/bin/sh\nexit 99\n").unwrap();
    fs::set_permissions(&steam, fs::Permissions::from_mode(0o700)).unwrap();
    let log = temp.path().join("child.log");
    let output = fs::File::create(&log).unwrap();
    let mut child = pinned_child(
        &mut Command::new(std::env::current_exe().unwrap()),
        temp.path(),
    )
    .args(["--exact", test, "--nocapture", "--test-threads=1"])
    .env("MYGS_TEST_STEAM_CLIENT_CASE", test)
    .env("MYGS_TEST_STEAM_COMMAND", &steam)
    .env("MYGS_TEST_ADAPTER_BINARY", adapter)
    .env("PATH", &bin)
    .env_remove("MYGS_STEAM_BACKEND")
    .stdin(Stdio::null())
    .stdout(output.try_clone().unwrap())
    .stderr(output)
    .spawn()
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "isolated Steam fixture timed out: {}",
                fs::read_to_string(&log).unwrap()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        status.success(),
        "isolated Steam fixture failed: {}",
        fs::read_to_string(&log).unwrap()
    );
    inspect(&fs::read_to_string(log).unwrap());
    true
}
