//! The desktop app's release check. One request to the pinned list of releases with no
//! user or device data. The list names each release's page, files and SHA-256 sums; a page or
//! file on another host than ours is refused. An AppImage updates in place after the download
//! matches its sum; the packaged installs (RPM, deb, Arch) get the release page.
use anyhow::{Context, Result, bail, ensure};
use mygs_library::version::Version;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

const RELEASES: &str = "https://files.mygamestation.app/updates/releases.json";
/// Where a release's files are. The list cannot name another place, so whoever controls only the
/// list's address cannot bring in a program of their own or an older one under a new number.
const DOWNLOAD: &str = "https://github.com/my-game-station/mygs/releases/download/";
/// Where a release's page may be.
const OURS: [&str; 2] = [
    "https://files.mygamestation.app/",
    "https://github.com/my-game-station/",
];
const MAX_LIST: u64 = 4 << 20;
const MAX_APPIMAGE: u64 = 2 << 30;

/// The newest published release above `current`; pre-releases only on the testing channel, or when
/// the installed version is one itself: whoever runs a pre-release hears of the next.
fn newest<'a>(
    releases: &'a Value,
    current: &str,
    prerelease: bool,
) -> Option<(&'a str, &'a Value)> {
    let releases = releases.as_array()?;
    let own = format!("v{current}");
    let on_one = |r: &Value| r["tag_name"] == own.as_str() && r["prerelease"] == true;
    let prerelease = prerelease || releases.iter().any(on_one);
    let current = Version::parse(current)?;
    releases
        .iter()
        .filter(|r| r["draft"] != true && (prerelease || r["prerelease"] != true))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?.strip_prefix('v')?;
            // The version goes into file names: digits, dots, letters and dashes only.
            (tag.len() <= 40 && plain(tag, b"-."))
                .then(|| Version::parse(tag).map(|v| (v, tag, r)))?
        })
        .filter(|(v, ..)| *v > current)
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, tag, release)| (tag, release))
}

fn plain(text: &str, more: &[u8]) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || more.contains(&b))
}

/// An address on one of our own hosts, with nothing in it that leads elsewhere.
pub(crate) fn ours(url: &str) -> bool {
    OURS.iter().any(|own| {
        url.strip_prefix(own)
            .is_some_and(|path| plain(path, b"-._/") && !path.contains(".."))
    })
}

/// The release's page: the link a packaged install's notice opens.
fn page(release: &Value) -> Result<&str> {
    let page = release["html_url"].as_str().filter(|url| ours(url));
    page.context("Could not check for updates.")
}

/// Where the AppImage of the release `version` is, and its SHA-256.
fn file(release: &Value, version: &str) -> Result<(String, String)> {
    let name = appimage_name(version);
    let url = format!("{DOWNLOAD}v{version}/{name}");
    let mut assets = release["assets"].as_array().into_iter().flatten();
    let asset = assets
        .find(|asset| asset["name"] == name && asset["browser_download_url"] == url)
        .context("The release has no file for this install.")?;
    let sum = asset["digest"]
        .as_str()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|sum| sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("The release lists no checksum for the update.")?;
    Ok((url, sum.to_ascii_lowercase()))
}

fn appimage_name(version: &str) -> String {
    format!("MyGS-{version}-x86_64.AppImage")
}

/// Refuses a download whose SHA-256 is not the one the list gives.
fn verify(file: &Path, sum: &str) -> Result<()> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut std::fs::File::open(file)?, &mut hasher)?;
    ensure!(
        format!("{:x}", hasher.finalize()) == sum,
        "The update download is damaged."
    );
    Ok(())
}

/// Where the AppImage keeps its copies, one folder per build, under the home folder.
pub(crate) const COPIES: &str = ".local/opt/mygs-appimage";

/// The AppImage file this app was started from, when it runs from the AppImage's copy in
/// `~/.local/opt/mygs-appimage/` (packaging/AppRun). Packaged installs return None.
fn appimage(env: Option<&str>, exe: &Path, home: &Path) -> Option<PathBuf> {
    let path = PathBuf::from(env?);
    (path.is_absolute()
        && exe.starts_with(home.join(COPIES))
        && std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()))
    .then_some(path)
}

pub(crate) fn current_appimage() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    appimage(
        std::env::var("APPIMAGE").ok().as_deref(),
        &std::env::current_exe().ok()?,
        Path::new(&home),
    )
}

fn curl(limit: u64, max_time: &str) -> Command {
    let mut c = Command::new("curl");
    // `-q` first: ignore ~/.curlrc. Only a generic agent: no user or device data.
    c.arg("-q")
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--max-time", max_time, "--max-filesize", &limit.to_string()])
        .args(["-H", "User-Agent: mygs"]);
    c
}

fn fetch(url: &str, limit: u64) -> Result<Vec<u8>> {
    let out = curl(limit, "60")
        .arg("--")
        .arg(url)
        .output()
        .context("curl is required")?;
    if !out.status.success() {
        mygs_library::log::line(
            "update",
            &format!(
                "check failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        );
        bail!("Could not check for updates.");
    }
    ensure!(
        out.stdout.len() as u64 <= limit,
        "Could not check for updates."
    );
    Ok(out.stdout)
}

fn releases() -> Result<Value> {
    serde_json::from_slice(&fetch(RELEASES, MAX_LIST)?).context("Could not check for updates.")
}

/// `{version, page, inPlace}` when a newer release exists, else `{}`.
pub fn check(channel: &str) -> Result<Value> {
    let Some(current) = crate::app_version() else {
        mygs_library::log::line("update", "update check: app version not set");
        bail!("Could not check for updates.");
    };
    let in_place = current_appimage().is_some();
    offer(&releases()?, current, channel == "testing", in_place)
}

fn offer(list: &Value, current: &str, prerelease: bool, in_place: bool) -> Result<Value> {
    Ok(match newest(list, current, prerelease) {
        Some((version, release)) => json!({
            "version": version,
            "page": page(release)?,
            "inPlace": in_place,
        }),
        None => json!({}),
    })
}

/// Downloads `version`'s AppImage beside the running one, checks it against the sum in the list
/// and swaps it in; the next start runs it.
pub fn install(version: &str) -> Result<Value> {
    ensure!(
        Version::parse(version).is_some() && plain(version, b"-."),
        "Unknown update."
    );
    let target = current_appimage().context("This install updates through its package.")?;
    let directory = target
        .parent()
        .context("This install updates through its package.")?;
    let list = releases()?;
    let tag = format!("v{version}");
    let mut published = list.as_array().into_iter().flatten();
    let release = published
        .find(|release| release["draft"] != true && release["tag_name"] == tag.as_str())
        .context("Unknown update.")?;
    let (url, sum) = file(release, version)?;
    let staged = tempfile::Builder::new()
        .prefix(".mygs-update-")
        .tempfile_in(directory)
        .context("Could not save the update.")?;
    let out = curl(MAX_APPIMAGE, "3600")
        .arg("-o")
        .arg(staged.path())
        .arg("--")
        .arg(url)
        .output()
        .context("curl is required")?;
    if !out.status.success() {
        mygs_library::log::line(
            "update",
            &format!(
                "download failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        );
        bail!("Could not download the update.");
    }
    verify(staged.path(), &sum)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(staged.path(), std::fs::Permissions::from_mode(0o755))?;
    staged
        .persist(&target)
        .context("Could not save the update.")?;
    mygs_library::log::line("update", &format!("AppImage updated to {version}"));
    Ok(json!({"ok": true, "restart": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_refuses_without_the_app_version() {
        // Nothing in the test binary sets the version, so this returns before any fetch.
        assert!(check("stable").is_err());
    }

    #[test]
    fn newest_release_follows_the_channel_and_skips_drafts() {
        let list = json!([
            {"tag_name":"v0.32.0","draft":true},
            {"tag_name":"v0.31.1-testing.2","prerelease":true},
            {"tag_name":"v0.31.0"},
            {"tag_name":"v0.29.0"},
            {"tag_name":"v0.40.0/../x"},
        ]);
        let newest = |list: &Value, current: &str, testing: bool| {
            super::newest(list, current, testing).map(|(version, _)| version.to_owned())
        };
        assert_eq!(newest(&list, "0.30.0", false).as_deref(), Some("0.31.0"));
        assert_eq!(
            newest(&list, "0.30.0", true).as_deref(),
            Some("0.31.1-testing.2")
        );
        assert_eq!(newest(&list, "0.31.0", false), None);
        let early = json!([
            {"tag_name":"v0.33.0","prerelease":true},
            {"tag_name":"v0.32.0","prerelease":true},
            {"tag_name":"v0.31.0"},
        ]);
        assert_eq!(newest(&early, "0.32.0", false).as_deref(), Some("0.33.0"));
        assert_eq!(newest(&early, "0.31.0", false), None);
        assert_eq!(newest(&json!({}), "0.30.0", false), None);
    }

    const PAGE: &str = "https://github.com/my-game-station/mygs/releases/tag/v0.60.0";
    const FILE: &str = "https://github.com/my-game-station/mygs/releases/download/v0.60.0/MyGS-0.60.0-x86_64.AppImage";
    fn release(html_url: &str, download: &str, digest: &str) -> Value {
        json!([{"tag_name": "v0.60.0", "prerelease": false, "html_url": html_url, "assets": [
            {"name": "MyGS-0.60.0-x86_64.AppImage", "browser_download_url": download, "digest": digest}]}])
    }

    #[test]
    fn an_update_names_its_page_and_file_from_the_list() {
        let sum = "AB".repeat(32);
        let list = release(PAGE, FILE, &format!("sha256:{sum}"));
        let offered = offer(&list, "0.52.2", false, true).unwrap();
        assert_eq!(
            offered,
            json!({"version": "0.60.0", "page": PAGE, "inPlace": true})
        );
        let (url, found) = file(&list[0], "0.60.0").unwrap();
        assert_eq!((url.as_str(), found), (FILE, sum.to_ascii_lowercase()));
    }

    #[test]
    fn a_file_or_page_of_another_host_is_refused() {
        assert!(ours(PAGE) && ours("https://files.mygamestation.app/updates/x"));
        let sum = format!("sha256:{}", "ab".repeat(32));
        for other in [
            "https://example.com/my-game-station/mygs",
            "https://github.com/other/mygs/releases/tag/v0.60.0",
            "https://files.mygamestation.app.example.com/x",
            "https://github.com/my-game-station.example/x",
            "https://github.com/my-game-station/../other/x",
            "https://github.com/my-game-station/mygs?x=https://example.com",
            "http://github.com/my-game-station/mygs",
        ] {
            assert!(!ours(other), "{other}");
            assert!(offer(&release(other, FILE, &sum), "0.52.2", false, false).is_err());
            assert!(file(&release(PAGE, other, &sum)[0], "0.60.0").is_err());
        }
    }

    #[test]
    fn a_file_is_only_the_one_of_that_version_in_our_releases() {
        let sum = format!("sha256:{}", "ab".repeat(32));
        for other in [
            "https://files.mygamestation.app/updates/MyGS-0.60.0-x86_64.AppImage",
            "https://github.com/my-game-station/other/releases/download/v0.60.0/MyGS-0.60.0-x86_64.AppImage",
            "https://github.com/my-game-station/mygs/releases/download/v0.52.2/MyGS-0.52.2-x86_64.AppImage",
        ] {
            assert!(
                file(&release(PAGE, other, &sum)[0], "0.60.0").is_err(),
                "{other}"
            );
        }
        assert!(file(&release(PAGE, FILE, &sum)[0], "0.60.0").is_ok());
        assert!(file(&release(PAGE, FILE, &sum)[0], "0.61.0").is_err());
    }

    #[test]
    fn a_cut_or_empty_list_offers_nothing() {
        for list in [json!([]), json!({}), json!([{}]), json!([{"tag_name": 5}])] {
            assert_eq!(offer(&list, "0.52.2", true, true).unwrap(), json!({}));
        }
        let bare = json!([{"tag_name": "v0.60.0"}]);
        assert!(offer(&bare, "0.52.2", false, true).is_err());
        assert!(file(&bare[0], "0.60.0").is_err());
    }

    #[test]
    fn the_appimage_is_checked_against_the_lists_digest() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("MyGS.AppImage");
        std::fs::write(&image, b"appimage").unwrap();
        let sum = |digest: &str| {
            let list = release(PAGE, FILE, digest);
            file(&list[0], "0.60.0").map(|(_, sum)| sum)
        };
        let hash = |bytes: &[u8]| format!("sha256:{:x}", Sha256::digest(bytes));
        verify(&image, &sum(&hash(b"appimage")).unwrap()).unwrap();
        assert!(verify(&image, &sum(&hash(b"other")).unwrap()).is_err());
        assert!(sum("").is_err() && sum("sha256:12").is_err() && sum("md5:00").is_err());
    }

    #[test]
    fn only_an_appimage_copy_updates_in_place() {
        let home = tempfile::tempdir().unwrap();
        let image = home.path().join("MyGS.AppImage");
        std::fs::write(&image, b"x").unwrap();
        let copy = home
            .path()
            .join(".local/opt/mygs-appimage/build/bin/mygs-desktop");
        let packaged = Path::new("/usr/lib/mygs/mygs");
        let env = image.to_str();
        assert_eq!(appimage(env, &copy, home.path()), Some(image.clone()));
        assert_eq!(appimage(env, packaged, home.path()), None);
        assert_eq!(appimage(None, &copy, home.path()), None);
        assert_eq!(appimage(Some("MyGS.AppImage"), &copy, home.path()), None);
    }
}
