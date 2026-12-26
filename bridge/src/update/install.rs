//! Fetches a release's file for the way this MyGS was installed and installs it. The app shows
//! `status` meanwhile; `restart` finishes it. Failures are codes; the causes go to the log.
use super::*;
use mygs_library::{home, layout};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// Where a download waits, beside what it replaces. One left by a stopped app goes at the next.
const WORK: &str = ".mygs-update-";
const TAR: &str = ".local/opt/mygs-desktop";
const PACKAGED: &str = "/usr/lib/mygs/mygs";
/// Runs as root: checks the file again and installs it (packaging/install-update).
const HELPER: &str = "/usr/lib/mygs/bin/install-update";
const FINISH: &str = include_str!("finish.sh");
const MAX_DOWNLOAD: u64 = 2 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Package {
    Rpm,
    Deb,
    Arch,
}

/// How this MyGS was installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    AppImage(PathBuf),
    /// The folder that install.sh of the tar made.
    Tar(PathBuf),
    Package(Package),
    /// A developer's build or another package: the release's page is all there is.
    Other,
}

impl Kind {
    /// Whether `name` is this kind's file of the release `version` (tools/release.py names them).
    pub(super) fn takes(&self, name: &str, version: &str) -> bool {
        // GitHub writes a dot for the `~` of a pre-release.
        let dotted = version.replace('-', ".");
        match self {
            Kind::AppImage(_) => name == format!("MyGS-{version}-x86_64.AppImage"),
            Kind::Tar(_) => name == format!("mygs-{version}-linux-x86_64.tar.zst"),
            Kind::Package(Package::Arch) => {
                name == format!("mygs-{}-1-x86_64.pkg.tar.zst", version.replace('-', ""))
            }
            Kind::Package(Package::Deb) => name == format!("mygs_{dotted}-1_amd64.deb"),
            // The build system's Fedora stands between: `.fc45`.
            Kind::Package(Package::Rpm) => name
                .strip_prefix(&format!("mygs-{dotted}-1"))
                .and_then(|rest| rest.strip_suffix(".x86_64.rpm"))
                .is_some_and(|dist| {
                    let fedora = dist.strip_prefix(".fc");
                    dist.is_empty()
                        || fedora
                            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                }),
            Kind::Other => false,
        }
    }
}

/// `ask` runs a package manager's query and gives what it says, or nothing.
fn kind_of(
    exe: &Path,
    home: &Path,
    appimage: Option<PathBuf>,
    helper: bool,
    ask: impl Fn(&[&str]) -> Option<String>,
) -> Kind {
    if let Some(image) = appimage {
        return Kind::AppImage(image);
    }
    let tar = home.join(TAR);
    if exe == tar.join("mygs") && tar.join("install.sh").is_file() {
        return Kind::Tar(tar);
    }
    if exe != Path::new(PACKAGED) || !helper {
        return Kind::Other;
    }
    // Only our own package: another one with the same files, such as the AUR's, has its own updates.
    let owned = |question: &[&str], answer: &str| ask(question).is_some_and(|a| a.trim() == answer);
    let deb = format!("mygs: {PACKAGED}");
    if owned(&["pacman", "-Qqo", PACKAGED], "mygs") {
        Kind::Package(Package::Arch)
    } else if owned(&["rpm", "-qf", "--qf", "%{NAME}", PACKAGED], "mygs") {
        Kind::Package(Package::Rpm)
    } else if owned(&["dpkg-query", "-S", PACKAGED], &deb) {
        Kind::Package(Package::Deb)
    } else {
        Kind::Other
    }
}

pub(super) fn current() -> Kind {
    let (Ok(exe), Ok(home)) = (crate::app::own_exe(), home::get().home()) else {
        return Kind::Other;
    };
    let helper = Path::new(HELPER).is_file();
    kind_of(&exe, home, current_appimage(), helper, |question| {
        let out = Command::new(question[0]).args(&question[1..]).output();
        let out = out.ok().filter(|out| out.status.success())?;
        String::from_utf8(out.stdout).ok()
    })
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|e| e.into_inner())
}

static STEP: Mutex<Value> = Mutex::new(Value::Null);

/// `{step: "download", percent?}`, `{step: "install"}`, or null while nothing is installed.
pub fn status() -> Value {
    lock(&STEP).clone()
}

/// What `restart` still has to do: set once an install went well. A tar's unpacked download goes
/// in place only when nothing of the old one runs any more.
static READY: Mutex<Option<Option<PathBuf>>> = Mutex::new(None);
static INSTALLING: Mutex<()> = Mutex::new(());

/// Downloads this install's file of the release `version`, checks it against the sum in the list
/// and installs it, or leaves it ready for the restart.
pub fn install(version: &str) -> Result<Value> {
    let Ok(_only) = INSTALLING.try_lock() else {
        bail!("update-failed");
    };
    let done = install_as(&current(), version);
    *lock(&STEP) = Value::Null;
    *lock(&READY) = Some(done?);
    mygs_library::log::line("update", &format!("{version} is installed or ready"));
    Ok(json!({"ok": true}))
}

fn install_as(kind: &Kind, version: &str) -> Result<Option<PathBuf>> {
    let parsed = Version::parse(version).filter(|_| plain(version, b"-."));
    let installed = crate::app_version().and_then(Version::parse);
    ensure!(
        parsed.is_some() && parsed > installed && installed.is_some(),
        "update-failed"
    );
    let base = match kind {
        Kind::AppImage(image) => image.parent().context("update-failed")?.to_owned(),
        Kind::Tar(folder) => folder.parent().context("update-failed")?.to_owned(),
        Kind::Package(_) => home::get().cache()?.join(layout::DESKTOP_DATA),
        Kind::Other => bail!("update-failed"),
    };
    *lock(&STEP) = json!({"step": "download"});
    let list = releases().context("update-download-failed")?;
    let tag = format!("v{version}");
    let mut published = list.as_array().into_iter().flatten();
    let release = published
        .find(|release| release["draft"] != true && release["tag_name"] == tag.as_str())
        .context("update-failed")?;
    let (url, sum) = file(release, version, kind).context("update-failed")?;
    let work = work_folder(&base).context("update-save-failed")?;
    let download = work.path().join("download");
    fetch_file(&url, &download, work.path()).context("update-download-failed")?;
    verify(&download, &sum).context("update-damaged")?;
    *lock(&STEP) = json!({"step": "install"});
    match kind {
        Kind::AppImage(image) => {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&download, std::fs::Permissions::from_mode(0o755))
                .and_then(|()| std::fs::rename(&download, image))
                .context("update-save-failed")?;
            Ok(None)
        }
        Kind::Tar(_) => {
            unpack(&download, &work.path().join("mygs"))?;
            // Only the unpacked tree stays for the restart, which then removes the empty folder.
            for used in ["download", "headers", "errors"] {
                std::fs::remove_file(work.path().join(used)).context("update-save-failed")?;
            }
            Ok(Some(work.keep().join("mygs")))
        }
        Kind::Package(_) => as_root(Path::new("pkexec"), &download, &sum).map(|()| None),
        Kind::Other => bail!("update-failed"),
    }
}

/// A new private folder in `base`, without those that a stopped install left there.
fn work_folder(base: &Path) -> Result<tempfile::TempDir> {
    std::fs::create_dir_all(base)?;
    for old in std::fs::read_dir(base)?.flatten() {
        let ours = old.file_name().to_string_lossy().starts_with(WORK);
        if ours && old.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    let mut new = tempfile::Builder::new();
    Ok(new.prefix(WORK).permissions(private).tempdir_in(base)?)
}

/// Downloads `url` to `to`, telling `status` how far it is.
fn fetch_file(url: &str, to: &Path, work: &Path) -> Result<()> {
    let headers = work.join("headers");
    let errors = work.join("errors");
    let mut child = curl(MAX_DOWNLOAD, "3600")
        .arg("--dump-header")
        .arg(&headers)
        .arg("-o")
        .arg(to)
        .arg("--")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&errors)?)
        .spawn()
        .context("curl is required")?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let total = std::fs::read_to_string(&headers).unwrap_or_default();
        let done = std::fs::metadata(to).map_or(0, |m| m.len());
        *lock(&STEP) = match percent(done, &total) {
            Some(percent) => json!({"step": "download", "percent": percent}),
            None => json!({"step": "download"}),
        };
        std::thread::sleep(Duration::from_millis(250));
    };
    let said = std::fs::read_to_string(&errors).unwrap_or_default();
    ensure!(status.success(), "download failed: {}", said.trim());
    Ok(())
}

/// How much of the download is there, by the length that the last answer's `headers` give: the
/// answers before it only led there.
fn percent(done: u64, headers: &str) -> Option<u64> {
    let last = headers.rsplit("HTTP/").next()?;
    let total = last.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        let length = name.eq_ignore_ascii_case("content-length");
        length.then(|| value.trim().parse::<u64>().ok()).flatten()
    })?;
    (total > 0).then(|| (done.min(total) * 100) / total)
}

/// Unpacks the checked tar and asks its own check whether MyGS can start here.
fn unpack(file: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir(to).context("update-save-failed")?;
    let out = Command::new("tar")
        .args(["--zstd", "--no-same-owner", "--strip-components=1", "-C"])
        .arg(to)
        .arg("-xf")
        .arg(file)
        .output()
        .context("update-install-failed")?;
    said(&out).context("update-install-failed")?;
    let check = Command::new(to.join("bin/check-system")).output();
    said(&check.context("update-install-failed")?).context("update-install-failed")
}

fn said(out: &std::process::Output) -> Result<()> {
    let words = String::from_utf8_lossy(&out.stderr);
    ensure!(out.status.success(), "{}: {}", out.status, words.trim());
    Ok(())
}

/// The system asks the person and runs our helper as root, which trusts neither this process nor
/// the file.
fn as_root(pkexec: &Path, file: &Path, sum: &str) -> Result<()> {
    let out = Command::new(pkexec)
        .arg("--disable-internal-agent")
        .arg(HELPER)
        .arg(file)
        .arg(sum)
        .stdin(std::process::Stdio::null())
        .output()
        .context("update-no-permission")?;
    let code = match out.status.code() {
        Some(126) => "update-not-allowed",
        Some(127) => "update-no-permission",
        _ => "update-install-failed",
    };
    said(&out).context(code)
}

/// Quits MyGS with its tray and host and starts the new version, from a process of its own.
/// Refused with the reason while a game or a download runs.
pub async fn restart() -> Result<Value> {
    let unpacked = lock(&READY).clone().context("update-restart-failed")?;
    let blocked = crate::bridge::restart_blocked().await;
    if let Some(reason) = blocked.context("update-restart-failed")? {
        bail!(reason);
    }
    // The tray is what quits the app and the host.
    let tray = crate::single_instance::current_lock(crate::cli::Role::Tray);
    ensure!(
        tray.is_some_and(|lock| crate::single_instance::lock_held(&lock)),
        "update-restart-failed"
    );
    let installed = crate::app::own_exe().context("update-restart-failed")?;
    let start = crate::app::launcher_exec()
        .map_err(anyhow::Error::msg)
        .context("update-restart-failed")?;
    let log = crate::bridge::host_log_path(&crate::bridge::home());
    let paths = [installed, start, unpacked.unwrap_or_default(), log];
    let mut args = vec!["-c", FINISH, "mygs-update"];
    for path in &paths {
        args.push(path.to_str().context("update-restart-failed")?);
    }
    crate::app::spawn_detached(Path::new("/bin/sh"), &args).context("update-restart-failed")?;
    Ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn the_way_of_installing_comes_from_the_program_and_its_package() {
        let home = tempfile::tempdir().unwrap();
        let tar = home.path().join(TAR);
        let program = tar.join("mygs");
        let none = |_: &[&str]| None;
        let of = |exe: &Path, helper, ask: &dyn Fn(&[&str]) -> Option<String>| {
            kind_of(exe, home.path(), None, helper, ask)
        };
        assert_eq!(of(&program, true, &none), Kind::Other, "no install.sh");
        script(&tar.join("install.sh"), "");
        assert_eq!(of(&program, true, &none), Kind::Tar(tar.clone()));
        let image = PathBuf::from("/x/MyGS.AppImage");
        assert_eq!(
            kind_of(&program, home.path(), Some(image.clone()), true, none),
            Kind::AppImage(image)
        );
        let packaged = Path::new(PACKAGED);
        for (tool, answer, kind) in [
            ("pacman", "mygs\n", Kind::Package(Package::Arch)),
            ("pacman", "mygs-bin\n", Kind::Other),
            ("rpm", "mygs", Kind::Package(Package::Rpm)),
            ("rpm", "other", Kind::Other),
            (
                "dpkg-query",
                "mygs: /usr/lib/mygs/mygs\n",
                Kind::Package(Package::Deb),
            ),
            ("dpkg-query", "other: /usr/lib/mygs/mygs\n", Kind::Other),
        ] {
            let ask = |question: &[&str]| (question[0] == tool).then(|| answer.to_owned());
            assert_eq!(of(packaged, true, &ask), kind, "{tool} {answer}");
            assert_eq!(of(packaged, false, &ask), Kind::Other, "no helper");
            assert_eq!(
                of(Path::new("/src/target/release/mygs"), true, &ask),
                Kind::Other
            );
        }
    }

    #[test]
    fn each_kind_takes_only_its_own_file_of_that_version() {
        let kinds = [
            (Kind::AppImage("/x".into()), "MyGS-0.60.0-x86_64.AppImage"),
            (Kind::Tar("/x".into()), "mygs-0.60.0-linux-x86_64.tar.zst"),
            (Kind::Package(Package::Rpm), "mygs-0.60.0-1.fc45.x86_64.rpm"),
            (Kind::Package(Package::Deb), "mygs_0.60.0-1_amd64.deb"),
            (
                Kind::Package(Package::Arch),
                "mygs-0.60.0-1-x86_64.pkg.tar.zst",
            ),
        ];
        for (i, (kind, _)) in kinds.iter().enumerate() {
            for (j, (_, name)) in kinds.iter().enumerate() {
                assert_eq!(kind.takes(name, "0.60.0"), i == j, "{kind:?} {name}");
                assert!(!kind.takes(name, "0.60.1"));
                assert!(!Kind::Other.takes(name, "0.60.0"));
            }
        }
        let (rpm, deb, arch) = (
            Kind::Package(Package::Rpm),
            Kind::Package(Package::Deb),
            Kind::Package(Package::Arch),
        );
        assert!(rpm.takes("mygs-0.60.0-1.x86_64.rpm", "0.60.0"));
        assert!(!rpm.takes("mygs-0.60.0-1.fc45/../x.x86_64.rpm", "0.60.0"));
        assert!(rpm.takes(
            "mygs-0.60.0.testing.1-1.fc45.x86_64.rpm",
            "0.60.0-testing.1"
        ));
        assert!(deb.takes("mygs_0.60.0.testing.1-1_amd64.deb", "0.60.0-testing.1"));
        assert!(arch.takes(
            "mygs-0.60.0testing.1-1-x86_64.pkg.tar.zst",
            "0.60.0-testing.1"
        ));
    }

    #[test]
    fn progress_counts_against_the_last_answers_length() {
        let headers = "HTTP/2 302\r\ncontent-length: 0\r\nlocation: x\r\n\r\n\
                       HTTP/2 200\r\nContent-Length: 200\r\n\r\n";
        assert_eq!(percent(0, headers), Some(0));
        assert_eq!(percent(84, headers), Some(42));
        assert_eq!(percent(900, headers), Some(100));
        assert_eq!(percent(5, "HTTP/2 302\r\ncontent-length: 0\r\n\r\n"), None);
        assert_eq!(percent(5, "HTTP/2 200\r\n\r\n"), None);
        assert_eq!(percent(5, ""), None);
    }

    #[test]
    fn nothing_is_fetched_without_a_newer_version_and_a_known_install() {
        // The test binary has no version, so both stop before any request.
        for kind in [Kind::Other, Kind::Tar("/nowhere/mygs".into())] {
            for version in ["0.60.0", "../x", "0.60.0/x"] {
                let error = install_as(&kind, version).unwrap_err();
                assert_eq!(error.to_string(), "update-failed");
            }
        }
    }

    #[test]
    fn a_new_work_folder_is_private_and_clears_what_a_stopped_install_left() {
        let base = tempfile::tempdir().unwrap();
        std::fs::create_dir(base.path().join(".mygs-update-old")).unwrap();
        std::fs::create_dir(base.path().join("mygs-desktop")).unwrap();
        let work = work_folder(base.path()).unwrap();
        assert!(!base.path().join(".mygs-update-old").exists());
        assert!(base.path().join("mygs-desktop").exists());
        let mode = std::fs::metadata(work.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn the_tar_is_unpacked_only_where_mygs_can_start() {
        let dir = tempfile::tempdir().unwrap();
        for (starts, name) in [(true, "good"), (false, "bad")] {
            let tree = dir.path().join(name).join("mygs-0.60.0");
            script(
                &tree.join("bin/check-system"),
                if starts { "exit 0" } else { "exit 1" },
            );
            script(&tree.join("install.sh"), "");
            let file = dir.path().join(format!("{name}.tar.zst"));
            let packed = Command::new("tar")
                .args(["--zstd", "-C"])
                .arg(dir.path().join(name))
                .arg("-cf")
                .arg(&file)
                .arg("mygs-0.60.0")
                .status();
            assert!(packed.unwrap().success());
            let to = dir.path().join(format!("{name}-out"));
            let done = unpack(&file, &to);
            assert_eq!(done.is_ok(), starts);
            assert!(to.join("install.sh").is_file());
        }
        let broken = dir.path().join("broken");
        std::fs::write(&broken, "no tar").unwrap();
        let error = unpack(&broken, &dir.path().join("broken-out")).unwrap_err();
        assert_eq!(error.to_string(), "update-install-failed");
    }

    #[test]
    fn a_refused_question_a_missing_agent_and_a_failed_install_have_their_own_codes() {
        let dir = tempfile::tempdir().unwrap();
        let pkexec = dir.path().join("pkexec");
        let file = Path::new("/a file; $(x)");
        let run = |text: &str| {
            script(&pkexec, text);
            as_root(&pkexec, file, "ab").map_err(|e| e.to_string())
        };
        let exact = format!(
            "[ $# = 4 ] && [ \"$1\" = --disable-internal-agent ] && [ \"$2\" = {HELPER} ] && \
             [ \"$3\" = '/a file; $(x)' ] && [ \"$4\" = ab ]"
        );
        assert_eq!(run(&exact), Ok(()));
        assert_eq!(run("exit 126"), Err("update-not-allowed".into()));
        assert_eq!(run("exit 127"), Err("update-no-permission".into()));
        assert_eq!(run("exit 1"), Err("update-install-failed".into()));
        let missing = as_root(&dir.path().join("none"), file, "ab").unwrap_err();
        assert_eq!(missing.to_string(), "update-no-permission");
    }

    /// The whole way for whoever runs it, against the published releases: as an RPM install (this
    /// program as /usr/lib/mygs/mygs, a pkexec that already is root) or as a tar install.
    #[test]
    #[ignore = "replaces the installed MyGS; needs the network and a container of its own"]
    fn a_published_release_is_fetched_and_installed() {
        let old = std::env::var("MYGS_UPDATE_FROM").expect("the version to update from");
        crate::set_app_version(old.leak());
        let kind = current();
        assert_ne!(kind, Kind::Other);
        let found = check("testing").unwrap();
        println!("{kind:?} {found}");
        assert_eq!(found["inPlace"], json!(true));
        let version = found["version"].as_str().unwrap().to_owned();
        let work = std::thread::spawn(move || install(&version));
        let mut seen = Vec::new();
        while !work.is_finished() {
            let now = status();
            if seen.last() != Some(&now) {
                seen.push(now);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("{} {} .. {:?}", seen.len(), seen[0], seen.last());
        work.join().unwrap().unwrap();
        println!("ready {:?}", lock(&READY).as_ref().unwrap());
    }

    /// The whole script, with programs that only write down that they were called.
    #[test]
    fn finishing_quits_installs_and_starts_in_this_order() {
        for (quits, unpacked, calls) in [
            (true, true, "quit --tray --quit\ninstall\nstart\n"),
            (true, false, "quit --tray --quit\nstart\n"),
            (false, true, "quit --tray --quit\nstart\n"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            let log = at("calls");
            let note = |words: &str| format!("echo {words} >>'{}'", log.display());
            let end = if quits { "exit 0" } else { "exit 1" };
            script(&at("mygs"), &format!("{}\n{end}", note("quit \"$@\"")));
            script(&at("start"), &note("start"));
            script(&at("work/new/install.sh"), &note("install"));
            let new = if unpacked {
                at("work/new")
            } else {
                PathBuf::new()
            };
            let done = Command::new("/bin/sh")
                .args(["-c", FINISH, "mygs-update"])
                .args([at("mygs"), at("start"), new, at("log")])
                .status()
                .unwrap();
            assert!(done.success());
            assert_eq!(std::fs::read_to_string(&log).unwrap(), calls);
            // A refused quit keeps the download for the next try.
            assert_eq!(at("work").exists(), !(quits && unpacked));
        }
    }
}
