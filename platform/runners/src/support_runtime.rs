//! Explicit Steam Linux Runtime packages for UMU. Upstream owns the runtime's licence.
use super::*;
use crate::environment::safe_absolute;

fn support_archive(kind: &str) -> Result<&'static str> {
    match kind {
        "steamrt2" => Ok("SteamLinuxRuntime_soldier.tar.xz"),
        "steamrt3" => Ok("SteamLinuxRuntime_sniper.tar.xz"),
        "steamrt4" => Ok("SteamLinuxRuntime_4.tar.xz"),
        _ => bail!("Unsupported UMU support runtime"),
    }
}
pub(crate) fn is_support_kind(kind: &str) -> bool {
    matches!(kind, "steamrt2" | "steamrt3" | "steamrt4")
}
fn valid_build(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}
pub(crate) fn trusted_release(release: &Release) -> Result<bool> {
    if is_support_kind(&release.kind) {
        Ok(valid_build(&release.version)
            && release.name == support_archive(&release.kind)?
            && release.url
                == format!(
                    "https://repo.steampowered.com/{}/images/{}/{}",
                    release.kind, release.version, release.name
                ))
    } else {
        Ok(valid_url(&release.url, repo(&release.kind)?))
    }
}
pub(crate) fn support_releases(kind: &str, owner: &Path) -> Result<Vec<Release>> {
    ensure!(
        std::env::consts::ARCH == "x86_64",
        "This support runtime is for x86_64 hosts"
    );
    let name = support_archive(kind)?;
    let base = format!("https://repo.steampowered.com/{kind}/images");
    let pointer = String::from_utf8(curl(
        &format!("{base}/latest-public-beta.txt"),
        None,
        4096,
        owner,
    )?)?;
    let version = pointer.trim();
    ensure!(
        valid_build(version),
        "Invalid support runtime build identity"
    );
    let checksums = String::from_utf8(curl(
        &format!("{base}/{version}/SHA256SUMS"),
        None,
        1024 * 1024,
        owner,
    )?)?;
    let digest = checksums
        .lines()
        .find_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            (fields.len() == 2
                && fields[1].trim_start_matches('*') == name
                && fields[0].len() == 64
                && fields[0].bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| format!("sha256:{}", fields[0].to_lowercase()))
        })
        .context("Support runtime has no published SHA-256 digest")?;
    Ok(vec![Release {
        kind: kind.into(),
        version: version.into(),
        name: name.into(),
        url: format!("{base}/{version}/{name}"),
        size: 0,
        digest: Some(digest),
        checksum_url: None,
        published: None,
    }])
}

fn required_runtime(runner: &Runner) -> Result<Option<&'static str>> {
    let path = runner
        .path
        .parent()
        .context("Proton has no directory")?
        .join("toolmanifest.vdf");
    match declared_tool(&path)? {
        None => Ok(None),
        Some(app) => Ok(Some(
            support_kind(&app)
                .context("Selected Proton requires an unsupported support runtime")?,
        )),
    }
}
/// The support runtime MyGS manages for a Steam tool app id.
pub(crate) fn support_kind(app: &str) -> Option<&'static str> {
    match app {
        "1391110" => Some("steamrt2"),
        "1628350" => Some("steamrt3"),
        "4183110" => Some("steamrt4"),
        _ => None,
    }
}
/// Tokens of a Valve KeyValues text, each with whether it was quoted. Braces are dropped.
pub(crate) fn key_values(text: &str) -> Result<Vec<(String, bool)>> {
    let mut tokens = vec![];
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '/' && chars.peek() == Some(&'/') {
            for ch in chars.by_ref() {
                if ch == '\n' {
                    break;
                }
            }
            continue;
        }
        if ch == '"' {
            let mut value = String::new();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => {
                        value.push(chars.next().context("Invalid tool manifest escape")?);
                    }
                    other => value.push(other),
                }
            }
            ensure!(closed, "Invalid Proton tool manifest");
            tokens.push((value, true));
        } else if !ch.is_whitespace() && ch != '{' && ch != '}' {
            let mut value = String::from(ch);
            while chars
                .peek()
                .is_some_and(|c| !c.is_whitespace() && *c != '{' && *c != '}')
            {
                value.push(chars.next().unwrap());
            }
            tokens.push((value, false));
        }
    }
    Ok(tokens)
}
/// The tool app id a `toolmanifest.vdf` requires, if any.
pub(crate) fn declared_tool(path: &Path) -> Result<Option<String>> {
    let file = fs::File::open(path).context("Selected Proton has no tool manifest")?;
    let mut bytes = vec![];
    file.take(65537).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "Proton tool manifest is too large");
    let text = String::from_utf8(bytes).context("Invalid Proton tool manifest")?;
    let tokens = key_values(&text)?;
    ensure!(
        tokens.first().is_some_and(|(s, _)| s == "manifest"),
        "Invalid Proton tool manifest"
    );
    let values: Vec<_> = tokens
        .windows(2)
        .filter(|pair| pair[0].0 == "require_tool_appid")
        .map(|pair| pair[1].0.as_str())
        .collect();
    ensure!(values.len() <= 1, "Ambiguous Proton support runtime");
    Ok(values
        .first()
        .filter(|app| !app.is_empty() && **app != "0")
        .map(|app| app.to_string()))
}
fn support_ready(root: &Path) -> bool {
    root.join(".installed.ok").is_file()
        && root.join("_v2-entry-point").is_file()
        && root.join("toolmanifest.vdf").is_file()
        && root.join("pressure-vessel/bin/pv-verify").is_file()
}

/// Returns the declared requirement without network traffic or package installation.
pub fn umu_support_requirement(runner: &Runner) -> Result<Option<String>> {
    Ok(required_runtime(runner)?.map(str::to_owned))
}

pub(crate) fn prepare_umu_support(
    runner: &Runner,
    env: &mut BTreeMap<String, String>,
) -> Result<()> {
    env.insert("UMU_RUNTIME_UPDATE".into(), "0".into());
    env.insert("UMU_NO_PROTON".into(), "0".into());
    env.insert("UMU_NO_RUNTIME".into(), "0".into());
    env.insert("UMU_HTTP_RETRIES".into(), "0".into());
    env.insert("UMU_HTTP_TIMEOUT".into(), "5".into());
    let Some(kind) = required_runtime(runner)? else {
        return Ok(());
    };
    let selected = if let Some(configured) = env.get("UMU_FOLDERS_PATH") {
        let path = PathBuf::from(configured);
        safe_absolute(&path)?;
        ensure!(
            support_ready(&path.join("umu").join(kind)),
            "The selected UMU support runtime needs installation or repair"
        );
        path
    } else {
        let manager = RuntimeManager::from_home()?;
        let package = manager
            .installed()?
            .into_iter()
            .filter(|p| p.kind == kind)
            .max_by_key(|p| {
                p.version
                    .split('.')
                    .map(|n| n.parse::<u64>().unwrap_or(0))
                    .collect::<Vec<_>>()
            });
        if let Some(package) = package {
            let root = manager.root.join(&package.id);
            ensure!(
                support_ready(&root.join("umu").join(kind)),
                "The installed UMU support runtime needs repair"
            );
            root
        } else {
            let data = mygs_library::home::get()
                .data
                .clone()
                .context("HOME is unset")?;
            ensure!(
                support_ready(&data.join("umu").join(kind)),
                "Install the required UMU support runtime in Settings › Compatibility before playing"
            );
            data
        }
    };
    env.insert(
        "UMU_FOLDERS_PATH".into(),
        selected.to_string_lossy().into_owned(),
    );
    Ok(())
}

impl RuntimeManager {
    pub(crate) fn install_support_archive(
        &self,
        release: &Release,
        archive: &Path,
        can_publish: &dyn Fn() -> bool,
    ) -> Result<bool> {
        ensure!(
            trusted_release(release)?,
            "Untrusted support runtime release"
        );
        private_dir(&self.root)?;
        let id = format!("{}-{}", release.kind, release.version);
        let directory = self.root.join(&id);
        ensure!(!directory.exists(), "Support runtime is already installed");
        let staging = tempfile::Builder::new()
            .prefix(".support-")
            .tempdir_in(&self.root)?;
        extract_checked(
            xz2::read::XzDecoder::new(fs::File::open(archive)?),
            staging.path(),
        )?;
        let original = staging
            .path()
            .join(release.name.trim_end_matches(".tar.xz"));
        ensure!(
            original.is_dir() && !original.is_symlink(),
            "Support runtime archive has no runtime directory"
        );
        let umu = staging.path().join("umu");
        private_dir(&umu)?;
        let runtime = umu.join(&release.kind);
        fs::rename(original, &runtime)?;
        let verify = runtime.join("pressure-vessel/bin/pv-verify");
        ensure!(
            verify.is_file() && verify.canonicalize()?.starts_with(runtime.canonicalize()?),
            "Support runtime verification tool is missing"
        );
        let codename = match release.kind.as_str() {
            "steamrt2" => "soldier_platform_",
            "steamrt3" => "sniper_platform_",
            _ => "steamrt4_platform_",
        };
        let platforms: Vec<_> = fs::read_dir(&runtime)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .is_some_and(|v| v.to_string_lossy().starts_with(codename))
            })
            .collect();
        ensure!(
            platforms.len() == 1,
            "Support runtime platform is ambiguous or missing"
        );
        let mut command = Command::new(verify);
        command
            .arg("--quiet")
            .arg("--minimized-runtime")
            .arg(platforms[0].join("files"));
        if !crate::tool_jobs::run_owned(
            &mut command,
            &self.root,
            can_publish,
            std::time::Duration::from_secs(120),
        )? {
            return Ok(false);
        }
        ensure!(
            runtime.join("_v2-entry-point").is_file() && runtime.join("toolmanifest.vdf").is_file(),
            "Support runtime entry point is missing"
        );
        atomic(&runtime.join(".installed.ok"), b"ok\n")?;
        if !runtime.join("umu").exists() {
            std::os::unix::fs::symlink("_v2-entry-point", runtime.join("umu"))?;
        }
        let installed = Installed {
            id: id.clone(),
            kind: release.kind.clone(),
            version: release.version.clone(),
            executable: directory.join("umu").join(&release.kind).join("umu"),
        };
        atomic(
            &staging.path().join("mygs-runtime.json"),
            &serde_json::to_vec_pretty(&installed)?,
        )?;
        if !can_publish() {
            return Ok(false);
        }
        fs::rename(staging.path(), directory)?;
        fs::File::open(&self.root)?.sync_all()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn runner(root: &Path) -> Runner {
        let path = root.join("proton");
        fs::write(&path, "fixture").unwrap();
        Runner {
            name: "Proton".into(),
            path,
            kind: RunnerKind::Proton,
            family: "proton".into(),
            version: "1".into(),
            managed: false,
            id: None,
        }
    }
    #[test]
    fn umu_requires_declared_ready_runtime_and_freezes_its_updates() {
        let temp = tempfile::tempdir().unwrap();
        let runner = runner(temp.path());
        let mut env = BTreeMap::new();
        assert!(prepare_umu_support(&runner, &mut env).is_err());
        fs::write(
            temp.path().join("toolmanifest.vdf"),
            r#""manifest" { "require_tool_appid" "1628350" }"#,
        )
        .unwrap();
        assert_eq!(
            umu_support_requirement(&runner).unwrap(),
            Some("steamrt3".into())
        );
        env.insert(
            "UMU_FOLDERS_PATH".into(),
            temp.path().to_string_lossy().into(),
        );
        assert!(prepare_umu_support(&runner, &mut env).is_err());
        let support = temp.path().join("umu/steamrt3");
        fs::create_dir_all(support.join("pressure-vessel/bin")).unwrap();
        for file in [
            ".installed.ok",
            "_v2-entry-point",
            "toolmanifest.vdf",
            "pressure-vessel/bin/pv-verify",
        ] {
            fs::write(support.join(file), "fixture").unwrap();
        }
        prepare_umu_support(&runner, &mut env).unwrap();
        assert_eq!(env["UMU_RUNTIME_UPDATE"], "0");
        assert_eq!(env["UMU_FOLDERS_PATH"], temp.path().to_string_lossy());
        fs::write(
            temp.path().join("toolmanifest.vdf"),
            r#""manifest" { "require_tool_appid" "unknown" }"#,
        )
        .unwrap();
        assert!(prepare_umu_support(&runner, &mut env).is_err());
    }
    #[test]
    fn versioned_support_archive_is_verified_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("support.tar.xz");
        let file = fs::File::create(&archive).unwrap();
        let encoder = xz2::write::XzEncoder::new(file, 1);
        let mut builder = tar::Builder::new(encoder);
        for (file, bytes) in [
            (
                "pressure-vessel/bin/pv-verify",
                b"#!/bin/sh\nexit 0\n".as_slice(),
            ),
            ("_v2-entry-point", b"#!/bin/sh\nexit 0\n".as_slice()),
            ("toolmanifest.vdf", b"\"manifest\" {}".as_slice()),
            (
                "sniper_platform_fixture/files/fixture",
                b"fixture".as_slice(),
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(
                    &mut header,
                    format!("SteamLinuxRuntime_sniper/{file}"),
                    bytes,
                )
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
        let release=Release{kind:"steamrt3".into(),version:"0.20261101.1".into(),name:"SteamLinuxRuntime_sniper.tar.xz".into(),url:"https://repo.steampowered.com/steamrt3/images/0.20261101.1/SteamLinuxRuntime_sniper.tar.xz".into(),size:fs::metadata(&archive).unwrap().len(),digest:Some(format!("sha256:{}",hash_file::<Sha256>(&archive).unwrap())),checksum_url:None,published:None};
        let manager = RuntimeManager::new(temp.path().join("runtimes"));
        assert!(
            !manager
                .install_runtime_archive(&release, &archive, &|| false)
                .unwrap()
        );
        assert!(manager.installed().unwrap().is_empty());
        assert!(
            manager
                .install_runtime_archive(&release, &archive, &|| true)
                .unwrap()
        );
        let installed = manager.installed().unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].kind, "steamrt3");
        assert!(support_ready(
            &manager.root.join(&installed[0].id).join("umu/steamrt3")
        ));
        let mut unsafe_release = release;
        unsafe_release.version = "../latest".into();
        assert!(!trusted_release(&unsafe_release).unwrap());
    }
}
