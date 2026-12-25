use anyhow::{Context, Result, ensure};
use mygs_extension::forge::Forge;
use mygs_extension::install::{
    Fetch, Installer, Method, NotFound, OldProtocol, PAGE_CACHE, parse_repo_url,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "install/test_release_rule.rs"]
mod test_release_rule;
#[path = "install/test_releases.rs"]
mod test_releases;

/// Every URL maps to the file `<dir>/<path>/_`, so a response for `a/b` and one for `a/b/c` can coexist.
struct DirFetch(PathBuf);
impl Fetch for DirFetch {
    fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let path = self
            .0
            .join(
                url.strip_prefix("fixture://")
                    .context("not a fixture url")?,
            )
            .join("_");
        let b = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NotFound.into()),
            r => r.with_context(|| format!("cannot read {}", path.display()))?,
        };
        ensure!(b.len() as u64 <= limit, "too large");
        Ok(b)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()> {
        std::fs::write(dest, self.bytes(url, limit)?)?;
        Ok(())
    }
}

const ADAPTER: &str = env!("CARGO_BIN_EXE_mygs-test-adapter");
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn manifest(version: &str, install: &str) -> String {
    format!(
        "id = \"testemu\"\nname = \"Test\"\nversion = \"{version}\"\nlicense = \"MIT\"\nprotocol = 2\nroles = [\"emulator\"]\n\
         adapter = \"bin/adapter\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n{install}"
    )
}

const RELEASE: &str = "[install.release]\nasset = \"testemu-{version}-{arch}.tar.zst\"\nsha256_asset = \"{asset}.sha256\"\n";

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// Publish `bytes` as the fake GitHub response for the URL path `rel`.
fn serve(gh: &Path, rel: &str, bytes: &[u8]) {
    put(gh, &format!("{rel}/_"), bytes);
}

/// A fake GitHub with one release of `testemu` at `version`. `adapter` is the file packaged as bin/adapter.
fn github(dir: &Path, version: &str, adapter: &Path, extra: impl Fn(&Path)) -> Installer<DirFetch> {
    let gh = dir.join("gh");
    let text = manifest(version, RELEASE);
    serve(&gh, "api/repos/o/r", br#"{"default_branch":"main"}"#);
    serve(
        &gh,
        "api/repos/o/r/commits/main",
        format!("{{\"sha\":\"{SHA}\"}}").as_bytes(),
    );
    serve(
        &gh,
        &format!("api/repos/o/r/commits/v{version}"),
        format!("{{\"sha\":\"{SHA}\"}}").as_bytes(),
    );
    serve(
        &gh,
        &format!("raw/o/r/{SHA}/myextension.toml"),
        text.as_bytes(),
    );
    let tree = dir.join(format!("tree-{version}"));
    put(&tree, "myextension.toml", text.as_bytes());
    put(&tree, "bin/adapter", &std::fs::read(adapter).unwrap());
    Command::new("chmod")
        .arg("755")
        .arg(tree.join("bin/adapter"))
        .status()
        .unwrap();
    for asset in ["i.png", "l.png", "b.svg"] {
        put(&tree, asset, b"x");
    }
    extra(&tree);
    let arch = std::env::consts::ARCH;
    let name = format!("testemu-{version}-{arch}.tar.zst");
    let pkg = dir.join(format!("pkg-{version}.tar.zst"));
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
    let sum: String = Sha256::digest(std::fs::read(&pkg).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    serve(&gh, &format!("dl/{name}"), &std::fs::read(&pkg).unwrap());
    serve(
        &gh,
        &format!("dl/{name}.sha256"),
        format!("{sum}  {name}\n").as_bytes(),
    );
    let size = std::fs::metadata(&pkg).unwrap().len();
    let assets = serde_json::json!({"tag_name": format!("v{version}"), "assets": [
        {"name": name, "browser_download_url": format!("fixture://dl/{name}"), "size": size},
        {"name": format!("{name}.sha256"), "browser_download_url": format!("fixture://dl/{name}.sha256"), "size": 100}
    ]});
    serve(
        &gh,
        "api/repos/o/r/releases/latest",
        assets.to_string().as_bytes(),
    );
    serve(
        &gh,
        &format!("api/repos/o/r/releases/tags/v{version}"),
        assets.to_string().as_bytes(),
    );
    let mut i = Installer::github(dir.join("extensions"), DirFetch(gh));
    i.api = "fixture://api".into();
    i.raw = "fixture://raw".into();
    i.download_prefix = "fixture://".into();
    i
}

/// Create `i.data_dir("testemu")` (mode 0700) and write `version` into it, so
/// the reference adapter reports it as the hello version.
fn write_adapter_version<F: Fetch>(i: &Installer<F>, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    let data = i.data_dir("testemu");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(data.join("version"), version).unwrap();
}

#[test]
fn parses_github_urls() {
    let r = parse_repo_url("https://github.com/my-game-station/kytyps5-gs").unwrap();
    assert_eq!(
        (r.owner.as_str(), r.repo.as_str(), r.tag),
        ("my-game-station", "kytyps5-gs", None)
    );
    assert_eq!(
        parse_repo_url("https://github.com/o/r/releases/tag/v1.2")
            .unwrap()
            .tag
            .as_deref(),
        Some("v1.2")
    );
    assert_eq!(
        parse_repo_url("https://github.com/o/r.git/").unwrap().repo,
        "r"
    );
    for bad in [
        "http://github.com/o/r",
        "https://github.com/group/sub/r",
        "https://github.com/o",
        "https://github.com/../r",
        "https://github.com/o/r/tree/../x",
    ] {
        assert!(parse_repo_url(bad).is_err(), "accepted {bad}");
    }
}

#[test]
fn parses_urls_on_every_forge() {
    let cases = [
        ("https://github.com/o/r", ("o", "r", None)),
        ("https://github.com/o/r/tree/v1", ("o", "r", Some("v1"))),
        (
            "https://github.com/o/r/releases/tag/v2",
            ("o", "r", Some("v2")),
        ),
        (
            "https://gitlab.com/group/sub/repo",
            ("group/sub", "repo", None),
        ),
        (
            "https://gitlab.com/group/sub/repo/-/tree/v1",
            ("group/sub", "repo", Some("v1")),
        ),
        (
            "https://gitlab.com/group/sub/repo/-/releases/v2",
            ("group/sub", "repo", Some("v2")),
        ),
        ("https://codeberg.org/o/r", ("o", "r", None)),
        ("https://codeberg.org/o/r/tree/v1", ("o", "r", Some("v1"))),
        (
            "https://codeberg.org/o/r/releases/tag/v2",
            ("o", "r", Some("v2")),
        ),
        ("https://git.example.org/o/r", ("o", "r", None)),
        ("https://bitbucket.org/o/r", ("o", "r", None)),
    ];
    for (url, (owner, repo, tag)) in cases {
        let r = parse_repo_url(url).unwrap_or_else(|e| panic!("{url}: {e:#}"));
        assert_eq!(
            (r.owner.as_str(), r.repo.as_str(), r.tag.as_deref()),
            (owner, repo, tag),
            "{url}"
        );
    }
    for bad in [
        "http://github.com/o/r",
        "https://github.com/group/sub/r",
        "https://gitlab.com/a/b/c/d/e/r",
        "https://codeberg.org/o",
        "https://host:8443/o/r",
        "https://u@host/o/r",
    ] {
        assert!(parse_repo_url(bad).is_err(), "accepted {bad}");
    }
}

#[test]
fn bitbucket_release_install_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let i = Installer::github(t.path().to_path_buf(), DirFetch(t.path().join("none")));
    let e = i
        .prepare_release("https://bitbucket.org/o/r", "v1.0.0")
        .unwrap_err();
    assert!(format!("{e:#}").contains("releases-unavailable"), "{e:#}");
}

#[test]
fn unknown_forge_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let i = Installer::github(t.path().to_path_buf(), DirFetch(t.path().join("none")));
    let e = i.prepare("https://example.invalid/o/r").unwrap_err();
    assert!(format!("{e:#}").contains("forge-unknown"), "{e:#}");
}

struct MemFetch {
    files: std::collections::HashMap<String, Vec<u8>>,
    version_probes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl MemFetch {
    fn new(version_probes: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> Self {
        Self {
            files: Default::default(),
            version_probes,
        }
    }
    fn put(&mut self, url: &str, bytes: impl Into<Vec<u8>>) {
        self.files.insert(url.to_string(), bytes.into());
    }
}

impl Fetch for MemFetch {
    fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        if url.ends_with("/api/v1/version") {
            self.version_probes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        match self.files.get(url) {
            Some(bytes) => {
                ensure!(bytes.len() as u64 <= limit, "too large");
                Ok(bytes.clone())
            }
            None => Err(NotFound.into()),
        }
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()> {
        std::fs::write(dest, self.bytes(url, limit)?)?;
        Ok(())
    }
}

/// A Gitea `codeberg.org/o/r` publishing `testemu` `version` as a release package.
fn gitea_fetch(
    dir: &Path,
    version: &str,
    probes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> MemFetch {
    let seed = github(dir, version, Path::new(ADAPTER), |_| {});
    let arch = std::env::consts::ARCH;
    let name = format!("testemu-{version}-{arch}.tar.zst");
    let pkg = fs::read(seed.fetch.0.join(format!("dl/{name}/_"))).unwrap();
    let sum = fs::read(seed.fetch.0.join(format!("dl/{name}.sha256/_"))).unwrap();
    let manifest = fs::read(
        seed.fetch
            .0
            .join(format!("raw/o/r/{SHA}/myextension.toml/_")),
    )
    .unwrap();
    let size = pkg.len() as u64;
    let mut fetch = MemFetch::new(probes);
    let release = serde_json::json!([{
        "tag_name": format!("v{version}"),
        "prerelease": false,
        "draft": false,
        "published_at": "2026-11-01T00:00:00Z",
        "html_url": format!("https://codeberg.org/o/r/releases/tag/v{version}"),
        "assets": [
            {"name": name, "size": size, "browser_download_url": format!("https://codeberg.org/dl/{name}")},
            {"name": format!("{name}.sha256"), "size": sum.len(), "browser_download_url": format!("https://codeberg.org/dl/{name}.sha256")}
        ]
    }]);
    fetch.put(
        "https://codeberg.org/api/v1/repos/o/r/releases?limit=50",
        release.to_string().into_bytes(),
    );
    for url in [
        "https://codeberg.org/api/v1/repos/o/r/releases/latest".to_string(),
        format!("https://codeberg.org/api/v1/repos/o/r/releases/tags/v{version}"),
    ] {
        fetch.put(&url, release[0].to_string().into_bytes());
    }
    fetch.put(
        &format!("https://codeberg.org/api/v1/repos/o/r/commits?sha=v{version}&limit=1"),
        format!(r#"[{{"sha":"{SHA}"}}]"#).into_bytes(),
    );
    fetch.put(
        &format!("https://codeberg.org/api/v1/repos/o/r/raw/myextension.toml?ref={SHA}"),
        manifest,
    );
    fetch.put(&format!("https://codeberg.org/dl/{name}"), pkg);
    fetch.put(&format!("https://codeberg.org/dl/{name}.sha256"), sum);
    fetch
}

/// A Gitea `codeberg.org/o/r` publishing `testemu` 1.0.0 as a release package, with a fetch
/// that counts every `/api/v1/version` probe.
fn gitea_installer(
    dir: &Path,
) -> (
    Installer<MemFetch>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let probes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut fetch = gitea_fetch(dir, "1.0.0", probes.clone());
    fetch.put(
        "https://codeberg.org/api/v1/version",
        br#"{"version":"1.22.0"}"#.to_vec(),
    );
    (Installer::new(dir.join("extensions-gitea"), fetch), probes)
}

#[test]
fn a_forge_is_probed_once() {
    let t = tempfile::tempdir().unwrap();
    let (i, probes) = gitea_installer(t.path());
    let summary = i.prepare("https://codeberg.org/o/r").unwrap();
    assert_eq!(summary.repo.forge, Some(Forge::Gitea));
    assert_eq!(
        probes.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "inspect probes an unknown host once"
    );
    write_adapter_version(&i, "1.0.0");
    i.install(&summary).unwrap();
    i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        probes.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "an update reads the stored forge instead of probing again"
    );
}

#[test]
fn an_update_install_uses_the_stored_forge() {
    let t = tempfile::tempdir().unwrap();
    let probes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // The update fetch serves no version document: any forge probe fails.
    let fetch = gitea_fetch(t.path(), "1.1.0", probes.clone());
    let i = Installer::new(t.path().join("extensions"), fetch);
    let dir = i.root.join("testemu");
    fs::create_dir_all(dir.join("1.0.0")).unwrap();
    fs::write(dir.join(".current"), "1.0.0").unwrap();
    let source = serde_json::json!({
        "url": "https://codeberg.org/o/r",
        "owner": "o",
        "repo": "r",
        "forge": "gitea",
        "commit": SHA,
        "method": "release",
        "version": "1.0.0"
    });
    fs::write(dir.join("1.0.0/.source.json"), source.to_string()).unwrap();
    let source = i.source("testemu").unwrap();
    let summary = i
        .prepare_release_with(&source.repo().unwrap(), "v1.1.0")
        .unwrap();
    write_adapter_version(&i, "1.1.0");
    i.install(&summary).unwrap();
    assert_eq!(
        probes.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "an update install reads the stored forge instead of probing again"
    );
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.1.0");
}

#[test]
fn source_json_keeps_the_forge() {
    let t = tempfile::tempdir().unwrap();
    let (i, _) = gitea_installer(t.path());
    let summary = i.prepare("https://codeberg.org/o/r").unwrap();
    write_adapter_version(&i, "1.0.0");
    i.install(&summary).unwrap();
    let source: serde_json::Value =
        serde_json::from_slice(&fs::read(i.root.join("testemu/.source.json")).unwrap()).unwrap();
    assert_eq!(source["forge"], "gitea", "{source}");
    assert_eq!(source["url"], "https://codeberg.org/o/r", "{source}");
    let loaded = i.source("testemu").unwrap();
    assert_eq!(loaded.forge, Forge::Gitea);
    assert_eq!(loaded.url, "https://codeberg.org/o/r");
}

#[test]
fn existing_github_installs_still_load() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("extensions");
    let dir = root.join("testemu");
    fs::create_dir_all(dir.join("1.0.0")).unwrap();
    fs::write(dir.join(".current"), "1.0.0").unwrap();
    // A `.source.json` written before the `forge` field existed.
    let old = r#"{"url":"https://github.com/o/r","owner":"o","repo":"r",
                 "commit":"0123456789abcdef0123456789abcdef01234567",
                 "method":"release","version":"1.0.0"}"#;
    fs::write(dir.join("1.0.0/.source.json"), old).unwrap();
    let probes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let i = Installer::new(root, MemFetch::new(probes.clone()));
    let source = i.source("testemu").unwrap();
    assert_eq!(source.forge, Forge::GitHub);
    assert_eq!(source.url, "https://github.com/o/r");
    assert_eq!(probes.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn release_install_update_rollback_remove() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    let s = i.prepare("https://github.com/o/r").unwrap();
    assert!(matches!(s.method, Method::Release { .. }));
    let dir = i.install(&s).unwrap();
    assert!(dir.join("bin/adapter").is_file());
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.0.0");

    let i = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.1.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.1.0");
    assert_eq!(i.rollback("testemu").unwrap(), "1.0.0");
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.0.0");

    std::fs::write(i.data_dir("testemu").join("save.bin"), b"keep").unwrap();
    i.remove("testemu", false).unwrap();
    assert!(i.current("testemu").unwrap().is_none());
    assert!(i.data_dir("testemu").join("save.bin").is_file());
    i.remove("testemu", true).unwrap();
    assert!(!i.root.join("testemu").exists());
}

#[test]
fn current_rejects_a_manifest_id_that_differs_from_the_folder() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    std::fs::rename(i.root.join("testemu"), i.root.join("renamed")).unwrap();
    let e = i.current("renamed").unwrap_err();
    assert!(e.to_string().contains("does not match folder"), "{e}");
}

fn nothing_installed(i: &Installer<DirFetch>) {
    assert!(i.current("testemu").unwrap().is_none());
    let left: Vec<_> = std::fs::read_dir(i.root.join("testemu"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n != "data" && n != ".last-build.log")
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");
}

#[test]
fn bad_checksum_bad_adapter_and_escaping_links_install_nothing() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    let mut s = i.prepare("https://github.com/o/r").unwrap();
    if let Method::Release { sha256, .. } = &mut s.method {
        *sha256 = "0".repeat(64);
    }
    assert!(i.install(&s).is_err());
    nothing_installed(&i);

    let t = tempfile::tempdir().unwrap();
    let failing = t.path().join("fail.sh");
    std::fs::write(&failing, "#!/bin/sh\nexit 1\n").unwrap();
    let i = github(t.path(), "1.0.0", &failing, |_| {});
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("adapter check failed"), "{e:#}");
    nothing_installed(&i);

    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        std::os::unix::fs::symlink("/etc", tree.join("escape")).unwrap();
    });
    write_adapter_version(&i, "1.0.0");
    assert!(
        i.install(&i.prepare("https://github.com/o/r").unwrap())
            .is_err()
    );
    nothing_installed(&i);
}

#[test]
fn mismatched_adapter_version_fails_and_installs_nothing() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    // Leave the default-reported adapter version ("0.1.0") in place, which
    // does not match the packaged manifest version "1.0.0".
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("adapter check failed"), "{e:#}");
    nothing_installed(&i);
}

#[test]
fn chained_and_dangling_links_install_nothing() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        std::fs::create_dir_all(tree.join("a/b/c")).unwrap();
        std::os::unix::fs::symlink("../../..", tree.join("a/b/c/s")).unwrap();
        std::os::unix::fs::symlink("a/b/c/s/../..", tree.join("t")).unwrap();
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("link"), "{e:#}");
    assert_eq!(
        e.downcast_ref::<mygs_extension::install::PackageRefused>(),
        Some(&mygs_extension::install::PackageRefused::Archive)
    );
    nothing_installed(&i);

    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        std::os::unix::fs::symlink("missing", tree.join("dangling")).unwrap();
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("link"), "{e:#}");
    assert_eq!(
        e.downcast_ref::<mygs_extension::install::PackageRefused>(),
        Some(&mygs_extension::install::PackageRefused::Archive)
    );
    nothing_installed(&i);
}

#[test]
fn relative_links_inside_the_package_install() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        put(tree, "lib/libfoo.so.1", b"lib");
        std::os::unix::fs::symlink("libfoo.so.1", tree.join("lib/libfoo.so")).unwrap();
        std::os::unix::fs::symlink("i.png", tree.join("alias.png")).unwrap();
    });
    write_adapter_version(&i, "1.0.0");
    let target = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let link = target.join("lib/libfoo.so");
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("libfoo.so.1"));
    assert_eq!(std::fs::read(&link).unwrap(), b"lib");
    assert_eq!(
        std::fs::read(target.join("alias.png")).unwrap(),
        std::fs::read(target.join("i.png")).unwrap()
    );
}

#[test]
fn a_link_escaping_the_package_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        std::os::unix::fs::symlink("../outside", tree.join("escape")).unwrap();
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("link"), "{e:#}");
    assert_eq!(
        e.downcast_ref::<mygs_extension::install::PackageRefused>(),
        Some(&mygs_extension::install::PackageRefused::Archive)
    );
    nothing_installed(&i);

    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        std::os::unix::fs::symlink("b", tree.join("a")).unwrap();
        std::os::unix::fs::symlink("..", tree.join("b")).unwrap();
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("link"), "{e:#}");
    assert_eq!(
        e.downcast_ref::<mygs_extension::install::PackageRefused>(),
        Some(&mygs_extension::install::PackageRefused::Archive)
    );
    nothing_installed(&i);
}

#[test]
fn an_absolute_link_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        std::os::unix::fs::symlink("/etc", tree.join("escape")).unwrap();
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("absolute"), "{e:#}");
    nothing_installed(&i);
}

#[test]
fn checksum_must_be_lowercase_hex_and_download_url_must_match_prefix() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let name = format!("testemu-1.0.0-{}.tar.zst", std::env::consts::ARCH);
    let sum_path = i.fetch.0.join(format!("dl/{name}.sha256/_"));
    let sum = std::fs::read_to_string(&sum_path).unwrap();
    std::fs::write(&sum_path, sum.to_ascii_uppercase()).unwrap();
    let e = i.prepare("https://github.com/o/r").unwrap_err();
    assert!(format!("{e:#}").contains("lowercase"), "{e:#}");

    let t = tempfile::tempdir().unwrap();
    let mut i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    i.download_prefix = "https://".into();
    let e = i.prepare("https://github.com/o/r").unwrap_err();
    assert!(format!("{e:#}").contains("does not start with"), "{e:#}");
}

#[test]
fn the_manifest_checksum_asset_is_used_first() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let gh = &i.fetch.0;
    let arch = std::env::consts::ARCH;
    let name = format!("testemu-1.0.0-{arch}.tar.zst");
    let correct = std::fs::read_to_string(gh.join(format!("dl/{name}.sha256/_")))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let wrong = "0".repeat(64);
    let custom = manifest(
        "1.0.0",
        "[install.release]\nasset = \"testemu-{version}-{arch}.tar.zst\"\nsha256_asset = \"pkg.sum\"\n",
    );
    serve(
        gh,
        &format!("raw/o/r/{SHA}/myextension.toml"),
        custom.as_bytes(),
    );
    serve(gh, "dl/pkg.sum", format!("{correct}  {name}\n").as_bytes());
    serve(gh, "dl/SHA256SUMS", format!("{wrong}  {name}\n").as_bytes());
    let size = std::fs::metadata(gh.join(format!("dl/{name}/_")))
        .unwrap()
        .len();
    let release = serde_json::json!({"tag_name": "v1.0.0", "assets": [
        {"name": name, "browser_download_url": format!("fixture://dl/{name}"), "size": size},
        {"name": "pkg.sum", "browser_download_url": "fixture://dl/pkg.sum", "size": 70},
        {"name": "SHA256SUMS", "browser_download_url": "fixture://dl/SHA256SUMS", "size": 70}
    ]});
    serve(
        gh,
        "api/repos/o/r/releases/latest",
        release.to_string().as_bytes(),
    );
    let s = i.prepare("https://github.com/o/r").unwrap();
    let Method::Release { sha256, .. } = s.method else {
        panic!("expected a release");
    };
    assert_eq!(sha256, correct, "pkg.sum wins over SHA256SUMS");
}

#[test]
fn stale_staging_is_removed_even_when_read_only() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    let stale = i.root.join("testemu/.staging-old/sub");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("f"), b"x").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o500)).unwrap();
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    assert!(!i.root.join("testemu/.staging-old").exists());
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

const SOURCE: &str = "[install.source]\ndepends = [\"cp\", \"mkdir\"]\n\
    build = [[\"mkdir\", \"-p\", \"out/bin\"], [\"cp\", \"adapter-bin\", \"out/bin/adapter\"]]\n\
    stage = [[\"cp\", \"-r\", \"out/bin\", \"{stage}/bin\"], [\"cp\", \"i.png\", \"l.png\", \"b.svg\", \"{stage}/\"]]\n";

/// A local git repository and fake GitHub for `testemu` at `version` with the given `[install]` text.
/// Returns the installer, the fake GitHub dir and the commit.
fn source_fixture(
    t: &Path,
    install: &str,
    version: &str,
) -> (Installer<DirFetch>, PathBuf, String) {
    let repo = t.join("clone/o/r");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    put(
        &repo,
        "myextension.toml",
        manifest(version, install).as_bytes(),
    );
    put(&repo, "adapter-bin", &std::fs::read(ADAPTER).unwrap());
    for asset in ["i.png", "l.png", "b.svg"] {
        put(&repo, asset, b"x");
    }
    Command::new("chmod")
        .arg("755")
        .arg(repo.join("adapter-bin"))
        .status()
        .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "x"]);
    let sha = git(&repo, &["rev-parse", "HEAD"]);

    let gh = t.join("gh");
    serve(&gh, "api/repos/o/r", br#"{"default_branch":"main"}"#);
    serve(
        &gh,
        "api/repos/o/r/commits/main",
        format!("{{\"sha\":\"{sha}\"}}").as_bytes(),
    );
    serve(
        &gh,
        &format!("raw/o/r/{sha}/myextension.toml"),
        manifest(version, install).as_bytes(),
    );
    let mut i = Installer::github(t.join("extensions"), DirFetch(gh.clone()));
    i.api = "fixture://api".into();
    i.raw = "fixture://raw".into();
    i.download_prefix = "fixture://".into();
    i.clone_base = t.join("clone").to_string_lossy().to_string();
    i.git_protocols = "file".into(); // the clone source is a local path
    (i, gh, sha)
}

#[test]
fn source_build_and_missing_tools() {
    let t = tempfile::tempdir().unwrap();
    let (i, gh, sha) = source_fixture(t.path(), SOURCE, "2.0.0");
    write_adapter_version(&i, "2.0.0");

    let s = i.prepare("https://github.com/o/r").unwrap();
    assert!(matches!(&s.method, Method::Source { missing } if missing.is_empty()));
    i.install(&s).unwrap();
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "2.0.0");

    let missing = SOURCE.replace("\"cp\", \"mkdir\"", "\"no-such-tool-mygs\"");
    serve(
        &gh,
        &format!("raw/o/r/{sha}/myextension.toml"),
        manifest("2.0.1", &missing).as_bytes(),
    );
    let s = i.prepare("https://github.com/o/r").unwrap();
    assert!(
        matches!(&s.method, Method::Source { missing } if missing == &vec!["no-such-tool-mygs".to_string()])
    );
    assert!(i.install(&s).is_err());
}

#[test]
fn git_is_limited_to_the_configured_protocols() {
    let t = tempfile::tempdir().unwrap();
    let (mut i, _, _) = source_fixture(t.path(), SOURCE, "2.0.0");
    write_adapter_version(&i, "2.0.0");
    i.git_protocols = "https".into(); // the fixture clones over the file transport
    let s = i.prepare("https://github.com/o/r").unwrap();
    assert!(i.install(&s).is_err());
    nothing_installed(&i);
}

#[test]
fn read_only_build_output_does_not_leave_staging_behind() {
    let t = tempfile::tempdir().unwrap();
    let ro = SOURCE
        .replace(
            "build = [",
            "build = [[\"mkdir\", \"-p\", \"ro/x\"], [\"chmod\", \"555\", \"ro\", \"ro/x\"], ",
        )
        .replace("\"cp\", \"mkdir\"", "\"cp\", \"mkdir\", \"chmod\"");
    let (i, _, _) = source_fixture(t.path(), &ro, "2.0.0");
    // No version file in the data dir: the adapter reports 0.1.0, so the install fails after the build.
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("adapter check failed"), "{e:#}");
    nothing_installed(&i);
}

/// Fails the release lookup with something other than "not found".
struct Flaky(DirFetch);
impl Fetch for Flaky {
    fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        ensure!(!url.contains("/releases/"), "HTTP 403 rate limited");
        self.0.bytes(url, limit)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()> {
        self.0.file(url, dest, limit)
    }
}

#[test]
fn source_fallback_only_when_no_release_or_no_asset() {
    let t = tempfile::tempdir().unwrap();
    let both = format!("{RELEASE}{SOURCE}");
    let (i, gh, sha) = source_fixture(t.path(), &both, "2.0.0");

    // No release at all (404): source build.
    assert!(matches!(
        i.prepare("https://github.com/o/r").unwrap().method,
        Method::Source { .. }
    ));

    // A release without the asset: source build.
    serve(
        &gh,
        "api/repos/o/r/releases/latest",
        br#"{"tag_name": "v2.0.0", "assets": []}"#,
    );
    serve(
        &gh,
        "api/repos/o/r/commits/v2.0.0",
        format!("{{\"sha\":\"{sha}\"}}").as_bytes(),
    );
    assert!(matches!(
        i.prepare("https://github.com/o/r").unwrap().method,
        Method::Source { .. }
    ));

    // Any other lookup error is reported, not hidden by a source build.
    let mut f = Installer::github(i.root.clone(), Flaky(DirFetch(gh)));
    f.api = i.api.clone();
    f.raw = i.raw.clone();
    let e = f.prepare("https://github.com/o/r").unwrap_err();
    assert!(format!("{e:#}").contains("rate limited"), "{e:#}");
}

#[test]
fn untagged_url_installs_the_latest_release_tag_not_the_default_branch() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    // The default branch is ahead of the latest release: it holds a newer manifest.
    let gh = &i.fetch.0;
    let newer = "f".repeat(40);
    serve(
        gh,
        "api/repos/o/r/commits/main",
        format!("{{\"sha\":\"{newer}\"}}").as_bytes(),
    );
    serve(
        gh,
        &format!("raw/o/r/{newer}/myextension.toml"),
        manifest("2.0.0", RELEASE).as_bytes(),
    );

    let s = i.prepare("https://github.com/o/r").unwrap();
    assert_eq!(s.manifest.version, "1.0.0");
    assert_eq!(s.commit, SHA);
    assert!(matches!(s.method, Method::Release { .. }));
    i.install(&s).unwrap();
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.0.0");

    // An explicit tag still wins over the latest release.
    let s = i
        .prepare("https://github.com/o/r/releases/tag/v1.0.0")
        .unwrap();
    assert_eq!(s.commit, SHA);
}

#[test]
fn a_version_named_like_a_marker_file_installs_without_collision() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "current", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "current");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "current");
    assert!(i.root.join("testemu/current").is_dir());
    assert!(i.root.join("testemu/.current").is_file());
}

#[test]
fn installer_refuses_invalid_extension_ids() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    for id in ["-x", "Bad", "", "steam", "local", &"a".repeat(33)] {
        assert!(i.current(id).is_err(), "accepted {id:?}");
    }
    assert!(i.current("testemu").unwrap().is_none());
}

#[test]
fn an_unmarked_version_dir_is_replaced_but_a_marked_one_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    let leftover = i.root.join("testemu/1.0.0/sub");
    std::fs::create_dir_all(&leftover).unwrap();
    std::fs::write(leftover.join("f"), b"x").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&leftover, std::fs::Permissions::from_mode(0o500)).unwrap();
    let s = i.prepare("https://github.com/o/r").unwrap();
    i.install(&s).unwrap();
    assert!(!i.root.join("testemu/1.0.0/sub").exists());
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.0.0");
    let error = i.install(&s).unwrap_err().to_string();
    assert!(error.contains("already installed"), "{error}");
}

/// Another build of the kept version takes its place, and only once it is ready.
#[test]
fn the_kept_version_is_replaced_by_another_build_only_when_that_is_ready() {
    let t = tempfile::tempdir().unwrap();
    let url = "https://github.com/o/r";
    for version in ["1.0.0", "1.1.0"] {
        let i = github(t.path(), version, Path::new(ADAPTER), |_| {});
        write_adapter_version(&i, version);
        i.install(&i.prepare(url).unwrap()).unwrap();
    }
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        put(tree, "again", b"x")
    });
    write_adapter_version(&i, "1.0.0");
    let mut s = i.prepare(url).unwrap();
    let Method::Release { sha256, .. } = &mut s.method else {
        panic!("{:?}", s.method);
    };
    let right = std::mem::replace(sha256, "0".repeat(64));
    i.install(&s).unwrap_err();
    assert_eq!(i.previous("testemu").as_deref(), Some("1.0.0"));
    assert!(!i.root.join("testemu/1.0.0/again").exists());
    let Method::Release { sha256, .. } = &mut s.method else {
        unreachable!();
    };
    *sha256 = right;
    i.install(&s).unwrap();
    assert!(i.root.join("testemu/1.0.0/again").exists());
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.0.0");
    assert_eq!(i.rollback("testemu").unwrap(), "1.1.0");
}

/// Package extra: a read-only folder with a file in it.
fn read_only_folder(tree: &Path) {
    put(tree, "ro/f", b"x");
    assert!(
        Command::new("chmod")
            .arg("555")
            .arg(tree.join("ro"))
            .status()
            .unwrap()
            .success()
    );
}

/// Let the temp dir be deleted again.
fn unlock(dir: &Path) {
    let _ = Command::new("chmod")
        .arg("-R")
        .arg("u+rwX")
        .arg(dir)
        .status();
}

#[test]
fn update_prune_and_remove_cope_with_read_only_folders_in_installed_versions() {
    let t = tempfile::tempdir().unwrap();
    for version in ["1.0.0", "1.1.0", "1.2.0"] {
        let i = github(t.path(), version, Path::new(ADAPTER), read_only_folder);
        write_adapter_version(&i, version);
        i.install(&i.prepare("https://github.com/o/r").unwrap())
            .unwrap();
    }
    // 1.0.0 (read-only folder inside) was pruned by the third install.
    let i = github(t.path(), "1.2.0", Path::new(ADAPTER), read_only_folder);
    assert!(!i.root.join("testemu/1.0.0").exists());
    assert!(i.root.join("testemu/1.1.0/ro/f").is_file());
    i.remove("testemu", false).unwrap();
    assert!(!i.root.join("testemu/1.1.0").exists());
    assert!(!i.root.join("testemu/1.2.0").exists());
    // delete_data too.
    let i = github(t.path(), "1.3.0", Path::new(ADAPTER), read_only_folder);
    write_adapter_version(&i, "1.3.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    i.remove("testemu", true).unwrap();
    assert!(!i.root.join("testemu").exists());
    unlock(t.path());
}

fn replace_manifest(tree: &Path, make: impl Fn(&Path)) {
    std::fs::remove_file(tree.join("myextension.toml")).unwrap();
    make(&tree.join("myextension.toml"));
}

#[test]
fn a_fifo_manifest_in_a_package_is_refused_without_blocking() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        replace_manifest(tree, |p| {
            assert!(Command::new("mkfifo").arg(p).status().unwrap().success())
        });
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("special file"), "{e:#}");
    nothing_installed(&i);
}

#[test]
fn a_symlink_manifest_in_a_package_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        let text = std::fs::read(tree.join("myextension.toml")).unwrap();
        put(tree, "real.toml", &text);
        replace_manifest(tree, |p| {
            std::os::unix::fs::symlink("real.toml", p).unwrap()
        });
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(format!("{e:#}").contains("regular file"), "{e:#}");
    nothing_installed(&i);
}

#[test]
fn a_release_with_the_asset_but_no_checksum_is_an_error_not_a_source_build() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let name = format!("testemu-1.0.0-{}.tar.zst", std::env::consts::ARCH);
    let release = serde_json::json!({"tag_name": "v1.0.0", "assets": [
        {"name": name, "browser_download_url": format!("fixture://dl/{name}"), "size": 10}
    ]});
    serve(
        &i.fetch.0,
        "api/repos/o/r/releases/latest",
        release.to_string().as_bytes(),
    );
    let e = i.prepare("https://github.com/o/r").unwrap_err();
    assert!(format!("{e:#}").contains("no testemu-1.0.0"), "{e:#}");
}

#[test]
fn install_records_its_source_and_tracks_updates_previous_and_disabled() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    // An install without a record has no source and is skipped by the check.
    assert!(i.source("testemu").is_none());
    i.install(
        &i.prepare("https://github.com/o/r/releases/tag/v1.0.0")
            .unwrap(),
    )
    .unwrap();
    let source = i.source("testemu").unwrap();
    assert_eq!(
        (
            source.url.as_str(),
            source.owner.as_str(),
            source.repo.as_str(),
            source.method.as_str(),
            source.version.as_str(),
            source.tag.as_deref()
        ),
        (
            "https://github.com/o/r",
            "o",
            "r",
            "release",
            "1.0.0",
            Some("v1.0.0")
        )
    );
    assert_eq!(source.commit, SHA);
    let file = i.root.join("testemu/.source.json");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(i.previous("testemu").is_none());

    // Up to date, then a newer release: the check caches, installs nothing.
    let info = i.check_update("testemu").unwrap().unwrap();
    assert!(
        !info.available
            && info.version.as_deref() == Some("1.0.0")
            && info.checked_at.as_deref().is_some_and(|t| t.len() == 20)
    );
    let newer = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    let info = newer.check_update("testemu").unwrap().unwrap();
    assert!(info.available && info.version.as_deref() == Some("1.1.0"));
    assert_eq!(newer.update_info("testemu"), Some(info));
    assert_eq!(
        newer.current("testemu").unwrap().unwrap().0.version,
        "1.0.0"
    );
    // Installing it drops the cached answer and keeps the old version as previous.
    write_adapter_version(&newer, "1.1.0");
    newer
        .install(&newer.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    assert!(newer.update_info("testemu").is_none());
    assert_eq!(newer.previous("testemu").as_deref(), Some("1.0.0"));
    assert_eq!(newer.source("testemu").unwrap().version, "1.1.0");

    // Disabled marker.
    assert!(!newer.is_disabled("testemu"));
    newer.set_enabled("testemu", false).unwrap();
    assert!(newer.is_disabled("testemu"));
    newer.set_enabled("testemu", true).unwrap();
    newer.set_enabled("testemu", true).unwrap();
    assert!(!newer.is_disabled("testemu"));
    assert!(
        newer.set_enabled("absent", false).is_err() && newer.set_enabled("../x", false).is_err()
    );

    // An invalid legacy record is ignored when no per-version record exists.
    fs::remove_file(newer.root.join("testemu/1.1.0/.source.json")).unwrap();
    std::fs::write(&file, r#"{"url":"https://example.com/x","owner":"o","repo":"r","commit":"c","method":"release","version":"1"}"#).unwrap();
    assert!(newer.source("testemu").is_none());
    assert!(newer.check_update("testemu").unwrap().is_none());
}

#[test]
fn current_release_source_wins_after_interrupted_publication() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    let dir = i.root.join("testemu");
    fs::create_dir_all(dir.join("1.1.0")).unwrap();
    let old = r#"{"url":"https://github.com/o/old","owner":"o","repo":"old",
                 "commit":"old","method":"release","version":"1.0.0"}"#;
    let new = r#"{"url":"https://github.com/o/new","owner":"o","repo":"new",
                 "commit":"new","method":"release","version":"1.1.0"}"#;
    fs::write(dir.join(".current"), "1.1.0").unwrap();
    fs::write(dir.join(".source.json"), old).unwrap();
    fs::write(dir.join("1.1.0/.source.json"), new).unwrap();

    assert_eq!(i.source("testemu").unwrap().repo, "new");
    fs::write(
        dir.join("1.1.0/.source.json"),
        new.replace("https://github.com/o/new", ""),
    )
    .unwrap();
    assert!(i.source("testemu").is_none());
}

#[test]
fn rollback_rewrites_the_source_record_to_the_version_it_switches_to() {
    let t = tempfile::tempdir().unwrap();
    let old = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&old, "1.0.0");
    old.install(
        &old.prepare("https://github.com/o/r/releases/tag/v1.0.0")
            .unwrap(),
    )
    .unwrap();
    assert!(
        old.root.join("testemu/1.0.0/.source.json").is_file(),
        "each version keeps its own record"
    );
    let i = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.1.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    assert_eq!(
        (
            i.source("testemu").unwrap().version,
            i.source("testemu").unwrap().tag
        ),
        ("1.1.0".into(), None)
    );

    i.rollback("testemu").unwrap();
    let s = i.source("testemu").unwrap();
    assert_eq!(
        (
            s.version.as_str(),
            s.tag.as_deref(),
            s.commit.as_str(),
            s.method.as_str()
        ),
        ("1.0.0", Some("v1.0.0"), SHA, "release")
    );
    i.rollback("testemu").unwrap();
    assert_eq!(i.source("testemu").unwrap().version, "1.1.0");

    // A version installed before per-version records: the repository stays, the build is unknown.
    std::fs::remove_file(i.root.join("testemu/1.0.0/.source.json")).unwrap();
    i.rollback("testemu").unwrap();
    let s = i.source("testemu").unwrap();
    assert_eq!(
        (
            s.url.as_str(),
            s.version.as_str(),
            s.commit.as_str(),
            s.method.as_str(),
            s.tag
        ),
        ("https://github.com/o/r", "1.0.0", "", "", None)
    );
}

#[test]
fn repair_replaces_the_current_version_and_keeps_previous() {
    let t = tempfile::tempdir().unwrap();
    let old = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&old, "1.0.0");
    old.install(&old.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let i = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.1.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let summary = i.prepare("https://github.com/o/r").unwrap();
    let dir = i.root.join("testemu/1.1.0");

    // Plain install refuses the installed version; repair refuses every other.
    assert!(i.install(&summary).is_err());
    std::fs::remove_file(dir.join("bin/adapter")).unwrap();
    std::fs::write(dir.join("junk.txt"), "x").unwrap();
    std::fs::remove_file(i.root.join("testemu/.source.json")).unwrap();
    assert_eq!(i.repair(&summary).unwrap(), dir);
    assert!(dir.join("bin/adapter").is_file() && !dir.join("junk.txt").exists());
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.1.0");
    assert_eq!(i.previous("testemu").as_deref(), Some("1.0.0"));
    assert_eq!(i.source("testemu").unwrap().commit, SHA);
    assert!(
        !i.root
            .join("testemu")
            .read_dir()
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".staging-"))
    );

    let previous = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&previous, "1.0.0");
    let e = previous
        .repair(
            &previous
                .prepare("https://github.com/o/r/releases/tag/v1.0.0")
                .unwrap(),
        )
        .unwrap_err();
    assert!(format!("{e:#}").contains("installed version only"), "{e:#}");
    assert_eq!(
        previous.current("testemu").unwrap().unwrap().0.version,
        "1.1.0"
    );
}

#[test]
fn repair_restores_a_missing_current_folder_and_sweeps_leftovers() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let ext = i.root.join("testemu");
    let dir = ext.join("1.0.0");
    // The current folder is gone, and caches and a crash leftover of the swap are around.
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(ext.join(PAGE_CACHE), "{}").unwrap();
    std::fs::create_dir(ext.join(".repair-old-1.0.0")).unwrap();
    std::fs::write(ext.join(".repair-old-1.0.0/x"), "x").unwrap();
    let summary = i.prepare("https://github.com/o/r").unwrap();
    assert_eq!(i.repair(&summary).unwrap(), dir);
    assert!(dir.join("bin/adapter").is_file());
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.0.0");
    assert!(
        !ext.join(".repair-old-1.0.0").exists(),
        "the stale sweep cleans the side folder"
    );
    assert!(
        !ext.join(PAGE_CACHE).exists(),
        "a repair drops the cached page"
    );
}

#[test]
fn install_and_rollback_drop_the_cached_page() {
    let t = tempfile::tempdir().unwrap();
    let old = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&old, "1.0.0");
    old.install(&old.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let cache = old.root.join("testemu").join(PAGE_CACHE);
    std::fs::write(&cache, "{}").unwrap();
    let i = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.1.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    assert!(!cache.exists(), "update");
    std::fs::write(&cache, "{}").unwrap();
    i.rollback("testemu").unwrap();
    assert!(!cache.exists(), "rollback");
}

#[test]
fn a_disabled_marker_remembers_the_games() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let games = vec!["a".repeat(64), "b".repeat(64)];
    i.remember_games("testemu", &games).unwrap();
    assert!(
        i.disabled_games("testemu").is_empty(),
        "nothing is remembered for an enabled emulator"
    );
    i.set_enabled("testemu", false).unwrap();
    assert!(
        i.is_disabled("testemu") && i.disabled_games("testemu").is_empty(),
        "a bare marker has none"
    );
    i.remember_games("testemu", &games).unwrap();
    assert!(i.is_disabled("testemu"));
    assert_eq!(i.disabled_games("testemu"), games);
    i.set_enabled("testemu", true).unwrap();
    assert!(i.disabled_games("testemu").is_empty());
}

#[test]
fn prepare_tag_reads_the_given_release() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let s = i.prepare_tag("https://github.com/o/r", "v1.0.0").unwrap();
    assert_eq!(s.repo.tag.as_deref(), Some("v1.0.0"));
    assert_eq!(s.manifest.version, "1.0.0");
    assert!(matches!(s.method, Method::Release { .. }));
    // A tag in the URL is replaced by the given one.
    let e = i
        .prepare_tag("https://github.com/o/r/releases/tag/v1.0.0", "v9.9.9")
        .unwrap_err();
    assert!(
        format!("{e:#}").contains("v9.9.9") || format!("{e:#}").contains("not found"),
        "{e:#}"
    );
    assert!(i.prepare_tag("https://github.com/o/r", "../x").is_err());
}

/// `[[channels]]` of a project with Stable releases and Testing pre-releases tagged `-beta.<n>`.
const TESTING_CHANNELS: &str = "[[channels]]\nid = \"stable\"\nname = \"Stable\"\ntag = '^v\\d+\\.\\d+\\.\\d+$'\nprerelease = false\ndefault = true\n\
    [[channels]]\nid = \"testing\"\nname = \"Testing\"\ntag = '-beta\\.\\d+$'\nprerelease = true\n";

/// Publish `testemu`'s manifest with `channels` at `tag`.
fn channels_at(gh: &Path, tag: &str, channels: &str) {
    let version = tag.trim_start_matches('v');
    serve(
        gh,
        &format!("raw/o/r/{tag}/myextension.toml"),
        format!("{}{channels}", manifest(version, RELEASE)).as_bytes(),
    );
}

#[test]
fn read_releases_reads_the_channels_at_the_newest_tag_once() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let gh = &i.fetch.0;
    let arch = std::env::consts::ARCH;
    let assets = |v: &str| serde_json::json!([{"name": format!("testemu-{v}-{arch}.tar.zst")}, {"name": format!("testemu-{v}-{arch}.tar.zst.sha256")}]);
    let list = serde_json::json!([
        {"tag_name": "v1.1.0-rc.1", "prerelease": false, "draft": false, "published_at": "2026-11-02T00:00:00Z", "html_url": "https://github.com/o/r/releases/tag/v1.1.0-rc.1", "assets": assets("1.1.0-rc.1")},
        {"tag_name": "v1.0.0", "prerelease": false, "draft": false, "published_at": "2026-11-01T00:00:00Z", "html_url": "https://github.com/o/r/releases/tag/v1.0.0", "assets": assets("1.0.0")},
    ]);
    serve(
        gh,
        "api/repos/o/r/releases?per_page=100",
        list.to_string().as_bytes(),
    );
    let m = i.prepare("https://github.com/o/r").unwrap().manifest;
    // No manifest at the newest tag (404): the given manifest's channels (none declared, so the
    // implicit Stable channel takes both full releases). The miss is remembered for the tag.
    let found = i.read_releases("o", "r", &m, None).unwrap();
    assert_eq!(
        (found.manifest_tag.as_deref(), found.manifest.as_deref()),
        (Some("v1.1.0-rc.1"), None)
    );
    let ids: Vec<_> = found
        .channels
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str(), c.default))
        .collect();
    assert_eq!(ids, vec![("stable", "Stable", true)]);
    assert_eq!(
        found.channels[0].newest.as_ref().unwrap().tag,
        "v1.1.0-rc.1"
    );
    // The manifest at the newest tag declares a release-candidate channel.
    channels_at(
        gh,
        "v1.1.0-rc.1",
        "[[channels]]\nid = \"stable\"\nname = \"Stable\"\ntag = '^v\\d+\\.\\d+\\.\\d+$'\n[[channels]]\nid = \"rc\"\nname = \"Candidate\"\ntag = '-rc\\.'\n",
    );
    let found = i.read_releases("o", "r", &m, None).unwrap();
    assert_eq!(found.manifest_tag.as_deref(), Some("v1.1.0-rc.1"));
    assert_eq!(found.releases[0].channel, "rc");
    assert_eq!(
        found
            .channels
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["stable", "rc"]
    );
    assert_eq!(found.channels[0].newest.as_ref().unwrap().tag, "v1.0.0");
    assert_eq!(
        found.channels[1].newest.as_ref().unwrap().tag,
        "v1.1.0-rc.1"
    );
    // A manifest already read at the same tag is not read again.
    std::fs::remove_file(gh.join("raw/o/r/v1.1.0-rc.1/myextension.toml/_")).unwrap();
    let again = i
        .read_releases(
            "o",
            "r",
            &m,
            Some(("v1.1.0-rc.1", found.manifest.as_deref())),
        )
        .unwrap();
    assert_eq!(again, found);
    // A manifest of another emulator leaves the given manifest's channels.
    serve(
        gh,
        "raw/o/r/v1.1.0-rc.1/myextension.toml",
        (manifest("1.1.0-rc.1", RELEASE).replace("testemu", "other")
            + "[[channels]]\nid = \"rc\"\nname = \"RC\"\n")
            .as_bytes(),
    );
    let found = i.read_releases("o", "r", &m, None).unwrap();
    assert_eq!(
        found
            .channels
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["stable"]
    );
    // One MyGS cannot read is an error, not a silent fall back.
    serve(gh, "raw/o/r/v1.1.0-rc.1/myextension.toml", b"not toml");
    let e = i.read_releases("o", "r", &m, None).unwrap_err();
    assert!(
        format!("{e:#}").contains("myextension.toml at v1.1.0-rc.1"),
        "{e:#}"
    );
}

#[test]
fn a_protocol_1_manifest_at_the_newest_tag_is_refused_not_followed() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let gh = i.fetch.0.clone();
    release_list(
        &gh,
        &[
            ("v1.1.0-beta.1", "2026-11-03T00:00:00Z", true),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    serve(
        &gh,
        "raw/o/r/v1.1.0-beta.1/myextension.toml",
        format!("{}{TESTING_CHANNELS}", manifest_p1("1.1.0-beta.1", RELEASE)).as_bytes(),
    );
    let m = i.prepare("https://github.com/o/r").unwrap().manifest;
    let found = i.read_releases("o", "r", &m, None).unwrap();
    assert_eq!(
        found
            .channels
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["stable"]
    );
    assert_eq!(found.refused, vec!["v1.1.0-beta.1".to_string()]);
    assert_eq!(found.channels[0].newest.as_ref().unwrap().tag, "v1.0.0");
}

#[test]
fn a_later_protocol_manifest_of_another_shape_is_refused_not_an_error() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let gh = i.fetch.0.clone();
    release_list(
        &gh,
        &[
            ("v2.0.0", "2026-11-03T00:00:00Z", false),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    // Protocol 4 without keys this host requires (`adapter`, `assets`): the typed parse fails first.
    serve(
        &gh,
        "raw/o/r/v2.0.0/myextension.toml",
        b"id = \"testemu\"\nprotocol = 4\nroles = { emulator = true }\n",
    );
    let m = i.prepare("https://github.com/o/r").unwrap().manifest;
    let found = i.read_releases("o", "r", &m, None).unwrap();
    assert_eq!(found.refused, vec!["v2.0.0".to_string()]);
    assert_eq!(found.channels[0].newest.as_ref().unwrap().tag, "v1.0.0");
}

#[test]
fn a_protocol_3_release_is_offered_beside_protocol_2() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let gh = i.fetch.0.clone();
    release_list(
        &gh,
        &[
            ("v1.1.0", "2026-11-03T00:00:00Z", false),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    serve(
        &gh,
        "raw/o/r/v1.1.0/myextension.toml",
        manifest("1.1.0", RELEASE)
            .replace(
                "protocol = 2\nroles = [\"emulator\"]",
                "protocol = 3\nroles = [\"launcher\"]",
            )
            .as_bytes(),
    );
    let m = i.prepare("https://github.com/o/r").unwrap().manifest;
    assert_eq!(m.protocol, 2);
    let found = i.read_releases("o", "r", &m, None).unwrap();
    assert!(found.refused.is_empty(), "{:?}", found.refused);
    assert_eq!(found.channels[0].newest.as_ref().unwrap().tag, "v1.1.0");
}

#[test]
fn each_channel_offers_its_newest_protocol_2_release() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    let gh = i.fetch.0.clone();
    release_list(
        &gh,
        &[
            ("v1.1.0-beta.2", "2026-11-04T00:00:00Z", true),
            ("v1.0.1", "2026-11-03T00:00:00Z", false),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    channels_at(&gh, "v1.1.0-beta.2", TESTING_CHANNELS);
    serve(
        &gh,
        "raw/o/r/v1.0.1/myextension.toml",
        manifest_p1("1.0.1", RELEASE).as_bytes(),
    );
    // v1.0.0 has no manifest at its tag (404): kept.
    let m = i.prepare("https://github.com/o/r").unwrap().manifest;
    let found = i.read_releases("o", "r", &m, None).unwrap();
    let newest: Vec<_> = found
        .channels
        .iter()
        .map(|c| (c.id.as_str(), c.newest.as_ref().map(|r| r.tag.as_str())))
        .collect();
    assert_eq!(
        newest,
        vec![
            ("stable", Some("v1.0.0")),
            ("testing", Some("v1.1.0-beta.2"))
        ]
    );
    assert_eq!(found.refused, vec!["v1.0.1".to_string()]);
}

#[test]
fn a_protocol_1_install_is_offered_only_protocol_2_releases() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let installed = i.root.join("testemu/1.0.0/myextension.toml");
    unlock(installed.parent().unwrap());
    std::fs::write(&installed, manifest_p1("1.0.0", RELEASE)).unwrap();
    let gh = i.fetch.0.clone();
    release_list(
        &gh,
        &[
            ("v1.2.0", "2026-11-04T00:00:00Z", false),
            ("v1.1.0", "2026-11-03T00:00:00Z", false),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    serve(
        &gh,
        "raw/o/r/v1.2.0/myextension.toml",
        manifest_p1("1.2.0", RELEASE).as_bytes(),
    );
    channels_at(&gh, "v1.1.0", "");
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        (info.available, info.version.as_deref()),
        (true, Some("1.1.0"))
    );
}

/// Serve the release list of `o/r`: `(tag, published_at, prerelease)`, each with both package files.
fn release_list(gh: &Path, releases: &[(&str, &str, bool)]) {
    let arch = std::env::consts::ARCH;
    let list: Vec<_> = releases.iter().map(|(tag, at, pre)| {
        if *pre {
            // A test release has one of the two files, or it is passed over.
            serve(gh, &format!("raw/o/r/{tag}/recomplauncher.json"), b"{}");
        }
        let name = format!("testemu-{}-{arch}.tar.zst", tag.trim_start_matches('v'));
        serde_json::json!({"tag_name": tag, "prerelease": pre, "draft": false, "published_at": at,
            "html_url": format!("https://github.com/o/r/releases/tag/{tag}"),
            "assets": [{"name": name}, {"name": format!("{name}.sha256")}]})
    }).collect();
    serve(
        gh,
        "api/repos/o/r/releases?per_page=100",
        serde_json::to_string(&list).unwrap().as_bytes(),
    );
}

#[test]
fn a_check_reads_the_release_list_and_offers_the_channel_newest() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let gh = i.fetch.0.clone();
    release_list(
        &gh,
        &[
            ("v1.1.0-beta.1", "2026-11-03T00:00:00Z", true),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    channels_at(&gh, "v1.1.0-beta.1", TESTING_CHANNELS);
    // Before any check: the installed manifest's channels (the implicit Stable one).
    assert_eq!(
        i.channels("testemu")
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["stable"]
    );

    // Stable: up to date. The list is cached.
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        (
            info.available,
            info.version.as_deref(),
            info.channel.as_deref()
        ),
        (false, Some("1.0.0"), Some("stable"))
    );
    let cached = i.cached_releases("testemu").unwrap();
    assert_eq!(cached.releases.len(), 2);
    assert!(cached.channels[1].newest.is_some());
    assert_eq!(i.channel_name("testemu", "testing"), "Testing");

    // Testing offers the pre-release.
    i.set_channel("testemu", "testing").unwrap();
    assert_eq!(i.channel("testemu"), "testing");
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        (info.available, info.version.as_deref(), info.tag.as_deref()),
        (true, Some("1.1.0-beta.1"), Some("v1.1.0-beta.1"))
    );
    assert_eq!(i.update_info("testemu"), Some(info));

    // Skipped: not offered again until a newer one appears.
    i.skip_update("testemu", "1.1.0-beta.1").unwrap();
    assert!(!i.update_info("testemu").unwrap().available);
    assert!(!i.check_update("testemu").unwrap().unwrap().available);
    release_list(
        &gh,
        &[
            ("v1.1.0-beta.2", "2026-11-04T00:00:00Z", true),
            ("v1.1.0-beta.1", "2026-11-03T00:00:00Z", true),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    channels_at(&gh, "v1.1.0-beta.2", TESTING_CHANNELS);
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        (
            info.available,
            info.version.as_deref(),
            info.skipped.as_deref()
        ),
        (true, Some("1.1.0-beta.2"), Some("1.1.0-beta.1"))
    );

    // A stored channel the project does not declare (an old `nightly`) is the default one.
    i.set_channel("testemu", "nightly").unwrap();
    assert_eq!(i.channel("testemu"), "stable");
    assert_eq!(
        i.check_update("testemu")
            .unwrap()
            .unwrap()
            .channel
            .as_deref(),
        Some("stable")
    );
    assert!(i.set_channel("absent", "testing").is_err());
    assert!(i.set_channel("testemu", "Not An Id").is_err());
}

#[test]
fn a_missing_manifest_at_the_newest_tag_is_remembered_and_other_read_errors_fail_the_check() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let gh = i.fetch.0.clone();
    let ids = |i: &Installer<DirFetch>| {
        i.cached_releases("testemu")
            .unwrap()
            .channels
            .iter()
            .map(|c| c.id.clone())
            .collect::<Vec<_>>()
    };
    release_list(
        &gh,
        &[
            ("v1.1.0-beta.1", "2026-11-03T00:00:00Z", true),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    // No manifest at the newest tag (404): the installed manifest's channels; the miss is kept.
    i.check_update("testemu").unwrap().unwrap();
    let cached = i.cached_releases("testemu").unwrap();
    assert_eq!(
        (cached.manifest_tag.as_deref(), cached.manifest.as_deref()),
        (Some("v1.1.0-beta.1"), None)
    );
    assert_eq!(ids(&i), vec!["stable"]);
    // Not read again for the same tag.
    channels_at(&gh, "v1.1.0-beta.1", TESTING_CHANNELS);
    i.check_update("testemu").unwrap().unwrap();
    assert_eq!(ids(&i), vec!["stable"]);
    // A new tag whose manifest read fails for another reason: the check fails and the stored
    // list stays as it was.
    release_list(
        &gh,
        &[
            ("v1.1.0-beta.2", "2026-11-04T00:00:00Z", true),
            ("v1.1.0-beta.1", "2026-11-03T00:00:00Z", true),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    let broken = gh.join("raw/o/r/v1.1.0-beta.2/myextension.toml/_");
    std::fs::create_dir_all(&broken).unwrap();
    let stored = i.root.join("testemu/.releases.json");
    let before = std::fs::read(&stored).unwrap();
    assert!(i.check_update("testemu").is_err());
    assert_eq!(std::fs::read(&stored).unwrap(), before);
    // Once it reads, its channels apply.
    std::fs::remove_dir(&broken).unwrap();
    channels_at(&gh, "v1.1.0-beta.2", TESTING_CHANNELS);
    i.check_update("testemu").unwrap().unwrap();
    assert_eq!(ids(&i), vec!["stable", "testing"]);
}

#[test]
fn an_installed_release_no_channel_takes_is_not_updated_to_an_older_one() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    // The installed 1.0.0 is a pre-release; without declared channels only Stable (full
    // releases) is offered, and its newest is older.
    release_list(
        &i.fetch.0,
        &[
            ("v1.0.0", "2026-11-02T00:00:00Z", true),
            ("v0.9.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        (info.available, info.version.as_deref()),
        (false, Some("0.9.0"))
    );
    let cached = i.cached_releases("testemu").unwrap();
    assert_eq!(
        cached
            .releases
            .iter()
            .map(|r| r.tag.as_str())
            .collect::<Vec<_>>(),
        vec!["v0.9.0"]
    );
    assert!(!i.offer_from_cache("testemu").unwrap().unwrap().available);
}

#[test]
fn releases_no_channel_takes_offer_nothing_and_keep_the_list() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    // Only pre-releases, and no declared channel takes them: not the source-build path.
    fs::remove_file(i.fetch.0.join("api/repos/o/r/releases/latest/_")).unwrap();
    release_list(
        &i.fetch.0,
        &[
            ("v1.2.0-rc.1", "2026-11-03T00:00:00Z", true),
            ("v1.1.0-rc.1", "2026-11-02T00:00:00Z", true),
        ],
    );
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        (info.available, info.version.as_deref(), info.tag.as_deref()),
        (false, None, None)
    );
    let cached = i
        .cached_releases("testemu")
        .expect(".releases.json is kept");
    assert!(cached.releases.is_empty());
    assert_eq!(cached.published.len(), 2);
}

#[test]
fn a_release_list_from_an_older_host_keeps_its_offer_after_a_channel_change() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let rel = |tag: &str, channel: &str, at: &str, pre: bool| {
        serde_json::json!({"tag": tag, "version": tag.trim_start_matches('v'), "channel": channel,
        "published_at": at, "prerelease": pre, "installable": true, "notes_url": ""})
    };
    let old = serde_json::json!({
        "channels": {"stable": rel("v1.1.0", "stable", "2026-11-03T00:00:00Z", false)},
        "releases": [rel("v1.2.0-beta.1", "beta", "2026-11-04T00:00:00Z", true), rel("v1.1.0", "stable", "2026-11-03T00:00:00Z", false), rel("v1.0.0", "stable", "2026-11-01T00:00:00Z", false)],
        "rules_tag": "v1.2.0-beta.1",
    });
    std::fs::write(i.root.join("testemu/.releases.json"), old.to_string()).unwrap();
    std::fs::write(i.root.join("testemu/.channel"), "beta").unwrap();
    // Sorted into the installed manifest's channels (implicit Stable); `beta` is gone, so the
    // default is followed and its newer release is still offered.
    let cached = i.cached_releases("testemu").unwrap();
    assert_eq!(
        cached
            .channels
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["stable"]
    );
    assert!(cached.releases.iter().all(|r| r.channel == "stable"));
    assert_eq!(i.channel("testemu"), "stable");
    let offer = i.offer_from_cache("testemu").unwrap().unwrap();
    assert_eq!(
        (
            offer.available,
            offer.version.as_deref(),
            offer.channel.as_deref()
        ),
        (true, Some("1.1.0"), Some("stable"))
    );
}

#[test]
fn an_older_install_is_offered_the_newer_version_again_and_the_check_time_survives_installs() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    release_list(
        &i.fetch.0,
        &[
            ("v1.1.0", "2026-11-02T00:00:00Z", false),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    let checked = i.check_update("testemu").unwrap().unwrap();
    assert!(checked.available);
    i.skip_update("testemu", "0.9.0").unwrap();
    // An install keeps the check time and the skipped version, and drops the offer.
    let newer = github(t.path(), "1.0.1", Path::new(ADAPTER), |_| {});
    write_adapter_version(&newer, "1.0.1");
    newer
        .install(&newer.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let kept = newer.update_record("testemu").unwrap();
    assert_eq!(
        (
            kept.checked_at,
            kept.skipped.as_deref(),
            kept.available,
            kept.version
        ),
        (checked.checked_at, Some("0.9.0"), false, None)
    );
    assert!(newer.update_info("testemu").is_none());
    // The cached list offers the newer release again without a request.
    let offered = newer.offer_from_cache("testemu").unwrap().unwrap();
    assert_eq!(
        (offered.available, offered.version.as_deref()),
        (true, Some("1.1.0"))
    );
}

#[test]
fn a_rate_limit_is_reported_as_such() {
    use mygs_extension::install::{RateLimited, retry_time};
    struct Limited;
    impl Fetch for Limited {
        fn bytes(&self, _url: &str, _limit: u64) -> Result<Vec<u8>> {
            Err(RateLimited {
                until: Some(42),
                github: true,
            }
            .into())
        }
        fn file(&self, _url: &str, _dest: &Path, _limit: u64) -> Result<()> {
            unreachable!()
        }
    }
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let mut limited = Installer::github(i.root.clone(), Limited);
    limited.api = i.api.clone();
    let e = limited.check_update("testemu").unwrap_err();
    assert_eq!(
        e.downcast_ref::<RateLimited>(),
        Some(&RateLimited {
            until: Some(42),
            github: true,
        })
    );

    let headers =
        "HTTP/2 301\r\nlocation: x\r\n\r\nHTTP/2 403\r\nX-RateLimit-Reset: 1800000000\r\n\r\n";
    assert_eq!(retry_time(headers, 1_799_990_000), Some(1_800_000_000));
    assert_eq!(
        retry_time("HTTP/2 429\r\nretry-after: 60\r\n\r\n", 100),
        Some(160)
    );
    assert_eq!(retry_time("HTTP/2 403\r\n\r\n", 100), None);
}

#[test]
fn install_with_reports_stages_and_a_cancel_before_the_swap_installs_nothing() {
    use mygs_extension::install::{Cancelled, Hooks, Stage};
    use std::sync::Mutex;
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    let s = i.prepare("https://github.com/o/r").unwrap();

    // Cancelled once the package is downloaded: nothing is installed, no staging is left.
    let stages = Mutex::new(Vec::new());
    let stage = |s: Stage| stages.lock().unwrap().push(s);
    let cancel = || stages.lock().unwrap().contains(&Stage::Checking);
    let e = i
        .install_with(
            &s,
            &Hooks {
                stage: Some(&stage),
                cancelled: Some(&cancel),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(e.downcast_ref::<Cancelled>().is_some(), "{e:#}");
    nothing_installed(&i);

    let stages = Mutex::new(Vec::new());
    let bytes = Mutex::new(Vec::new());
    let stage = |s: Stage| stages.lock().unwrap().push(s);
    let progress = |d: u64, t: u64| bytes.lock().unwrap().push((d, t));
    i.install_with(
        &s,
        &Hooks {
            stage: Some(&stage),
            progress: Some(&progress),
            channel: Some("testing".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        *stages.lock().unwrap(),
        vec![Stage::Downloading, Stage::Checking, Stage::Installing]
    );
    let last = *bytes.lock().unwrap().last().unwrap();
    assert!(last.0 == last.1 && last.1 > 0, "{last:?}");
    assert_eq!(
        i.source("testemu").unwrap().channel.as_deref(),
        Some("testing")
    );
}

#[test]
fn parse_utc_reads_the_check_time() {
    use mygs_extension::install::parse_utc;
    assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_utc("2026-11-15T11:41:00Z"), Some(1_794_742_860));
    assert_eq!(parse_utc("2024-02-29T23:59:59Z"), Some(1_709_251_199));
    for bad in [
        "",
        "2026-11-15 11:41:00Z",
        "2026-13-15T11:41:00Z",
        "2026-11-15T11:41:00",
    ] {
        assert_eq!(parse_utc(bad), None, "{bad}");
    }
}

#[test]
fn a_far_retry_time_is_capped_at_a_day() {
    use mygs_extension::install::retry_time;
    assert_eq!(
        retry_time(
            "HTTP/2 429\r\nretry-after: 18446744073709551615\r\n\r\n",
            100
        ),
        Some(100 + 86_400)
    );
    assert_eq!(
        retry_time("HTTP/2 403\r\nx-ratelimit-reset: 99999999999\r\n\r\n", 100),
        Some(100 + 86_400)
    );
}

#[test]
fn a_refused_release_is_not_offered_again_after_a_new_read() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    release_list(
        &i.fetch.0,
        &[
            ("v1.1.0", "2026-11-02T00:00:00Z", false),
            ("v1.0.0", "2026-11-01T00:00:00Z", false),
        ],
    );
    assert!(i.check_update("testemu").unwrap().unwrap().available);
    i.refuse_release("testemu", "v1.1.0").unwrap();
    let cached = i.cached_releases("testemu").unwrap();
    assert!(!cached.releases[0].installable);
    assert_eq!(cached.channels[0].newest.as_ref().unwrap().tag, "v1.0.0");
    let info = i.check_update("testemu").unwrap().unwrap();
    assert!(!info.available, "{info:?}");
    assert_eq!(
        i.cached_releases("testemu").unwrap().refused,
        vec!["v1.1.0".to_string()]
    );

    // A Stable release offered through the Testing channel says Stable.
    i.set_channel("testemu", "testing").unwrap();
    release_list(
        &i.fetch.0,
        &[
            ("v1.2.0", "2026-11-04T00:00:00Z", false),
            ("v1.2.0-beta.1", "2026-11-03T00:00:00Z", true),
        ],
    );
    channels_at(&i.fetch.0, "v1.2.0", TESTING_CHANNELS);
    let info = i.check_update("testemu").unwrap().unwrap();
    assert_eq!(
        (info.version.as_deref(), info.channel.as_deref()),
        (Some("1.2.0"), Some("stable"))
    );
    assert_eq!(i.channel("testemu"), "testing");
}

#[test]
fn a_pre_release_tag_finds_its_package_when_the_committed_manifest_names_the_base_version() {
    // KytyPS5 commits `version = "0.8.0"` and adds `-testing.1` only when it builds the
    // package for the tag `v0.8.0-testing.1`.
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.2.0-testing.1", Path::new(ADAPTER), |_| {});
    serve(
        &i.fetch.0,
        &format!("raw/o/r/{SHA}/myextension.toml"),
        manifest("1.2.0", RELEASE).as_bytes(),
    );
    let summary = i
        .prepare_release("https://github.com/o/r", "v1.2.0-testing.1")
        .unwrap();
    assert!(
        matches!(summary.method, Method::Release { .. }),
        "{:?}",
        summary.method
    );
    assert_eq!(summary.manifest.version, "1.2.0-testing.1");
    // Another base version is still refused.
    serve(
        &i.fetch.0,
        &format!("raw/o/r/{SHA}/myextension.toml"),
        manifest("1.1.0", RELEASE).as_bytes(),
    );
    assert!(
        i.prepare_release("https://github.com/o/r", "v1.2.0-testing.1")
            .is_err()
    );
}

#[test]
fn prepare_release_needs_the_package_of_the_tags_version() {
    use mygs_extension::install::NoPackage;
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    assert!(matches!(
        i.prepare_release("https://github.com/o/r", "v1.0.0")
            .unwrap()
            .method,
        Method::Release { .. }
    ));
    // The manifest at the tag names another version: no package of 1.0.0 is looked up.
    serve(
        &i.fetch.0,
        &format!("raw/o/r/{SHA}/myextension.toml"),
        manifest("0.9.0", &format!("{RELEASE}{SOURCE}")).as_bytes(),
    );
    let e = i
        .prepare_release("https://github.com/o/r", "v1.0.0")
        .unwrap_err();
    assert!(e.downcast_ref::<NoPackage>().is_some(), "{e:#}");
    // No package and no source build.
    serve(
        &i.fetch.0,
        &format!("raw/o/r/{SHA}/myextension.toml"),
        manifest("1.0.0", RELEASE).as_bytes(),
    );
    serve(
        &i.fetch.0,
        "api/repos/o/r/releases/tags/v1.0.0",
        br#"{"tag_name": "v1.0.0", "assets": []}"#,
    );
    let e = i
        .prepare_release("https://github.com/o/r", "v1.0.0")
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "This release has no package MyGS can install."
    );
}

fn manifest_p1(version: &str, install: &str) -> String {
    manifest(version, install).replace("protocol = 2\nroles = [\"emulator\"]", "protocol = 1")
}

#[test]
fn a_protocol_1_package_installs_nothing() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |tree| {
        put(
            tree,
            "myextension.toml",
            manifest_p1("1.0.0", RELEASE).as_bytes(),
        )
    });
    write_adapter_version(&i, "1.0.0");
    let e = i
        .install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap_err();
    assert!(e.downcast_ref::<OldProtocol>().is_some(), "{e:#}");
    nothing_installed(&i);
}

#[test]
fn an_adapter_must_speak_protocol_2_with_the_manifest_roles() {
    for (file, text) in [("mode", "bad-protocol"), ("roles", "[\"launcher\"]")] {
        let t = tempfile::tempdir().unwrap();
        let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
        write_adapter_version(&i, "1.0.0");
        std::fs::write(i.data_dir("testemu").join(file), text).unwrap();
        let e = i
            .install(&i.prepare("https://github.com/o/r").unwrap())
            .unwrap_err();
        assert!(
            format!("{e:#}").contains("adapter check failed"),
            "{file}: {e:#}"
        );
        nothing_installed(&i);
    }
}

#[test]
fn prepare_release_refuses_a_protocol_1_tag_for_good() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    serve(
        &i.fetch.0,
        &format!("raw/o/r/{SHA}/myextension.toml"),
        manifest_p1("1.0.0", RELEASE).as_bytes(),
    );
    let e = i
        .prepare_release("https://github.com/o/r", "v1.0.0")
        .unwrap_err();
    assert!(e.downcast_ref::<OldProtocol>().is_some(), "{e:#}");
    assert_eq!(
        i.cached_releases("testemu").unwrap().refused,
        vec!["v1.0.0".to_string()]
    );
}

#[test]
fn rollback_to_a_protocol_1_version_is_refused_and_a_protocol_1_install_still_reads() {
    let t = tempfile::tempdir().unwrap();
    let old = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&old, "1.0.0");
    old.install(&old.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let i = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.1.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    let previous = i.root.join("testemu/1.0.0/myextension.toml");
    unlock(previous.parent().unwrap());
    std::fs::write(&previous, manifest_p1("1.0.0", RELEASE)).unwrap();
    let e = i.rollback("testemu").unwrap_err();
    assert!(e.downcast_ref::<OldProtocol>().is_some(), "{e:#}");
    assert_eq!(i.current("testemu").unwrap().unwrap().0.version, "1.1.0");
    let current = i.root.join("testemu/1.1.0/myextension.toml");
    unlock(current.parent().unwrap());
    std::fs::write(&current, manifest_p1("1.1.0", RELEASE)).unwrap();
    let (m, _) = i.current("testemu").unwrap().unwrap();
    assert!(!m.usable());
}

#[test]
fn install_repair_and_rollback_invalidate_generated_records() {
    use mygs_extension::install::GENERATED_RECORD;
    let temp = tempfile::tempdir().unwrap();
    let first = github(temp.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&first, "1.0.0");
    first
        .install(&first.prepare("https://github.com/o/r").unwrap())
        .unwrap();

    let journal = first.root.join("testemu").join(GENERATED_RECORD);
    let plant_record = || std::fs::write(&journal, br#"{"version":1,"files":{}}"#).unwrap();
    plant_record();
    let bad = github(temp.path(), "2.0.0", Path::new(ADAPTER), |tree| {
        put(
            tree,
            "myextension.toml",
            manifest("2.0.0", RELEASE)
                .replace("protocol = 2", "protocol = 1")
                .as_bytes(),
        );
    });
    assert!(
        bad.install(&bad.prepare("https://github.com/o/r").unwrap())
            .unwrap_err()
            .is::<OldProtocol>()
    );
    let (current, dir) = bad.current("testemu").unwrap().unwrap();
    assert_eq!(current.version, "1.0.0");
    assert!(dir.join("bin/adapter").is_file());
    assert!(journal.is_file());

    let second = github(temp.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    let summary = second.prepare("https://github.com/o/r").unwrap();
    write_adapter_version(&second, "1.1.0");
    second.install(&summary).unwrap();
    assert!(!journal.exists());
    plant_record();
    second.repair(&summary).unwrap();
    assert!(!journal.exists());
    plant_record();
    assert_eq!(second.rollback("testemu").unwrap(), "1.0.0");
    assert!(!journal.exists());

    // If invalidation fails, the current version must stay in place.
    std::fs::create_dir(&journal).unwrap();
    assert!(second.rollback("testemu").is_err());
    assert_eq!(
        second.current("testemu").unwrap().unwrap().0.version,
        "1.0.0"
    );
}

#[test]
fn switching_repositories_discards_cached_offers_including_on_rollback() {
    let t = tempfile::tempdir().unwrap();
    let i = github(t.path(), "1.0.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&i, "1.0.0");
    i.install(&i.prepare("https://github.com/o/r").unwrap())
        .unwrap();
    release_list(&i.fetch.0, &[("v2.0.0", "2026-11-02T00:00:00Z", false)]);
    assert!(i.check_update("testemu").unwrap().unwrap().available);

    let newer = github(t.path(), "1.1.0", Path::new(ADAPTER), |_| {});
    write_adapter_version(&newer, "1.1.0");
    let mut install = newer.prepare("https://github.com/o/r").unwrap();
    install.repo.repo = "other".into();
    newer.install(&install).unwrap();
    assert_eq!(newer.source("testemu").unwrap().repo, "other");
    assert!(newer.update_info("testemu").is_none());
    assert!(newer.offer_from_cache("testemu").unwrap().is_none());

    let old_path = i.fetch.0.join("api/repos/o/r/releases?per_page=100");
    let new_path = i.fetch.0.join("api/repos/o/other/releases?per_page=100");
    fs::create_dir_all(&new_path).unwrap();
    fs::copy(old_path.join("_"), new_path.join("_")).unwrap();
    assert!(newer.check_update("testemu").unwrap().unwrap().available);
    newer.rollback("testemu").unwrap();
    assert_eq!(newer.source("testemu").unwrap().repo, "r");
    assert!(newer.update_info("testemu").is_none());
    assert!(newer.cached_releases("testemu").is_none());
}
