use anyhow::Result;
use mygs_runners::*;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
};
fn package(root: &Path, id: &str) -> (Installed, Runner) {
    let directory = root.join(id);
    fs::create_dir_all(&directory).unwrap();
    let executable = directory.join("wine");
    fs::write(&executable, b"fixture, never execute").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let item = Installed {
        id: id.into(),
        kind: "wine".into(),
        version: id.into(),
        executable: executable.clone(),
    };
    fs::write(
        directory.join("mygs-runtime.json"),
        serde_json::to_vec(&item).unwrap(),
    )
    .unwrap();
    let runner = Runner {
        name: id.into(),
        path: executable,
        kind: RunnerKind::Wine,
        family: "wine-ge".into(),
        version: id.into(),
        managed: true,
        id: Some(id.into()),
    };
    (item, runner)
}
#[test]
fn an_ephemeral_prefix_cannot_lose_its_runtime_during_launch_or_descendant_handoff() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let settings = temp.path().join("config");
    let root = temp.path().join("runtimes");
    CompatibilityConfig {
        default_runner: RunnerKind::Native,
        ..Default::default()
    }
    .save(&settings)?;
    let manager = RuntimeManager::with_config_root(root.clone(), settings.clone());
    let (_, runner) = package(&root, "wine-1");
    package(&root, "wine-2");
    let env = BTreeMap::from([(
        "MYGS_RUNNER_BINDING".into(),
        serde_json::to_string(&RunnerBinding::from_runner(&runner)?)?,
    )]);
    let held = manager.hold_for_launch(Path::new("/bin/true"), &[], &env)?;
    assert!(
        manager.remove("wine-1", &settings).is_err(),
        "Even without a registered environment, the selected runtime must be held"
    );
    manager.remove("wine-2", &settings)?;
    let fds = held.raw_fds();
    let mut command = Command::new("/bin/sleep");
    command
        .arg("10")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(move || {
            for fd in &fds {
                if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(held);
    let protected = manager.remove("wine-1", &settings).is_err();
    let _ = child.kill();
    child.wait()?;
    assert!(
        protected,
        "The actual inherited descriptor must retain package ownership"
    );
    manager.remove("wine-1", &settings)?;
    Ok(())
}
