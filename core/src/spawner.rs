//! `PR_SET_PDEATHSIG` fires when the spawning THREAD exits, not the process. A child spawned
//! from a tokio blocking thread is killed when that thread idles out (10 s). Children that set
//! it are spawned here, from one thread that lives as long as the process.
use std::process::{Child, Command};
use std::sync::{Mutex, OnceLock, mpsc};

type Job = (Command, mpsc::Sender<std::io::Result<Child>>);

/// Spawn `command` from the process-long spawner thread.
pub fn spawn(command: Command) -> std::io::Result<Child> {
    static SPAWNER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let spawner = SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("mygs-spawner".into())
            .spawn(move || {
                for (mut command, reply) in rx {
                    let _ = reply.send(command.spawn());
                }
            })
            .expect("spawner thread");
        Mutex::new(tx)
    });
    let (reply, result) = mpsc::channel();
    spawner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .send((command, reply))
        .map_err(std::io::Error::other)?;
    result.recv().map_err(std::io::Error::other)?
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::CommandExt;
    use std::time::Duration;

    /// The capture worker died 10 s after a reshape: its spawning blocking thread idled out.
    #[test]
    fn a_child_outlives_the_short_thread_that_asked_for_it() {
        let mut command = std::process::Command::new("/usr/bin/sleep");
        command.arg("30");
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = std::thread::spawn(move || super::spawn(command).unwrap())
            .join()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let alive = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        let _ = child.wait();
        assert!(alive, "the child died with the thread that asked for it");
    }
}
