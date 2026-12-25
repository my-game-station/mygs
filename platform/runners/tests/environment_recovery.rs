use anyhow::{Result, ensure};
use mygs_runners::{EnvironmentLeaseOwner, EnvironmentOperation, EnvironmentStore, WindowsArch};
use std::{
    fs,
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
};
struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn barrier(path: &Path) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    ensure!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "Game lifetime is still held"
    );
    Ok(file)
}
#[test]
fn dead_owner_is_not_enough_while_the_game_lifetime_remains_inherited() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let profile = store.create("game", WindowsArch::Win64)?;
    fs::write(profile.prefix.join("save.dat"), b"newer progress")?;
    store.acquire("game", "interrupted", EnvironmentOperation::Game)?;
    let path = temp.path().join("game-lifetime.lock");
    let held = barrier(&path)?;
    let fd = held.as_raw_fd();
    let mut owner = OwnedChild(
        Command::new("/bin/sleep")
            .arg("15")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut game_command = Command::new("/bin/sleep");
    game_command
        .arg("15")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        game_command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut game = OwnedChild(game_command.spawn()?);
    drop(held);
    store.handoff_game(
        "game",
        "interrupted",
        EnvironmentLeaseOwner::for_pid(owner.0.id())?,
    )?;
    assert!(
        store
            .recover_stopped_game("game", "interrupted", || barrier(&path))
            .is_err(),
        "A live owner must not be recovered"
    );
    owner.0.kill()?;
    owner.0.wait()?;
    assert!(
        store
            .recover_stopped_game("game", "interrupted", || barrier(&path))
            .is_err(),
        "An inherited game lock still proves live descendants"
    );
    assert_eq!(
        store.record("game")?.lease.unwrap().operation_id,
        "interrupted"
    );
    game.0.kill()?;
    game.0.wait()?;
    assert!(
        store
            .recover_stopped_game("game", "wrong-attempt", || barrier(&path))
            .is_err()
    );
    store.recover_stopped_game("game", "interrupted", || barrier(&path))?;
    assert!(store.record("game")?.lease.is_none());
    assert_eq!(
        fs::read(profile.prefix.join("save.dat"))?,
        b"newer progress"
    );
    store.acquire("game", "next-game", EnvironmentOperation::Game)?;
    Ok(())
}
#[test]
fn recovery_cannot_clear_an_installer_or_migration_lease() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    store.create("game", WindowsArch::Win64)?;
    store.acquire("game", "installer", EnvironmentOperation::Installer)?;
    assert!(
        store
            .recover_stopped_game("game", "installer", || Ok(()))
            .is_err()
    );
    assert_eq!(
        store.record("game")?.lease.unwrap().operation,
        EnvironmentOperation::Installer
    );
    Ok(())
}

#[test]
fn an_exited_unreaped_owner_is_not_a_live_handoff_target() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    store.create("game", WindowsArch::Win64)?;
    store.acquire("game", "session", EnvironmentOperation::Game)?;
    let mut child = OwnedChild(Command::new("/bin/sleep").arg("10").spawn()?);
    let owner = EnvironmentLeaseOwner::for_pid(child.0.id())?;
    child.0.kill()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let stat = fs::read_to_string(format!("/proc/{}/stat", child.0.id()))?;
        if stat.rsplit_once(')').unwrap().1.split_whitespace().next() == Some("Z") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "owned child did not exit"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let alive = owner.is_alive()?;
    let handoff = store.handoff_game("game", "session", owner);
    child.0.wait()?;
    assert!(!alive, "A zombie cannot run or retain process-owned files");
    assert!(handoff.is_err());
    Ok(())
}
#[test]
fn a_dead_owners_game_lease_is_recovered_only_when_the_host_is_drained() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    store.create("game", WindowsArch::Win64)?;
    assert!(!store.recover_dead_game("game", || Ok(()))?, "no lease");
    store.acquire("game", "left", EnvironmentOperation::Game)?;
    assert!(
        !store.recover_dead_game("game", || Ok(()))?,
        "a live owner keeps its lease"
    );
    let mut owner = OwnedChild(
        Command::new("/bin/sleep")
            .arg("15")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    store.handoff_game(
        "game",
        "left",
        EnvironmentLeaseOwner::for_pid(owner.0.id())?,
    )?;
    owner.0.kill()?;
    owner.0.wait()?;
    let path = temp.path().join("game-lifetime.lock");
    let held = barrier(&path)?;
    assert!(
        store.recover_dead_game("game", || barrier(&path)).is_err(),
        "a held game lifetime means something still runs"
    );
    assert!(
        store
            .acquire("game", "next", EnvironmentOperation::Game)
            .is_err(),
        "the kept lease still refuses"
    );
    drop(held);
    assert!(store.recover_dead_game("game", || barrier(&path))?);
    assert!(store.record("game")?.lease.is_none());
    store.acquire("game", "next", EnvironmentOperation::Game)?;
    Ok(())
}
