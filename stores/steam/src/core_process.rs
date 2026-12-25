//! Signals use pinned kernel handles. A recycled numeric process group is never a target.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
    time::{Duration, Instant},
};
use tokio::process::Child;
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Observation {
    pub pid: u32,
    pub birth: u64,
}
impl Observation {
    pub(crate) fn new(pid: u32) -> Option<Self> {
        identity(pid).map(|(birth, ..)| Self { pid, birth })
    }
    pub(crate) fn alive(&self) -> bool {
        identity(self.pid).is_some_and(|value| value.0 == self.birth)
            && fs::read_to_string(format!("/proc/{}/stat", self.pid))
                .ok()
                .and_then(|value| {
                    value.rsplit_once(')').map(|(_, fields)| {
                        !matches!(fields.split_whitespace().next(), Some("Z" | "X"))
                    })
                })
                == Some(true)
    }
}
pub(crate) struct Cleanup {
    pub complete: bool,
    pub survivors: Vec<Observation>,
}
struct Process {
    pid: u32,
    birth: u64,
    fd: fs::File,
}
/// Start time, process group and parent of one of our own processes.
fn identity(pid: u32) -> Option<(u64, u32, u32)> {
    let dir = format!("/proc/{pid}");
    if fs::metadata(&dir).ok()?.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let stat = fs::read_to_string(format!("{dir}/stat")).ok()?;
    let fields = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    Some((
        fields.get(19)?.parse().ok()?,
        fields.get(2)?.parse().ok()?,
        fields.get(1)?.parse().ok()?,
    ))
}
pub(crate) fn current_identity() -> Result<(u32, u64)> {
    let pid = std::process::id();
    let (birth, ..) = identity(pid).context("Steam owner process identity unavailable")?;
    Ok((pid, birth))
}
impl Process {
    fn open(pid: u32) -> Result<Self> {
        let (birth, ..) = identity(pid).context("Steam helper process disappeared")?;
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32 };
        ensure!(fd >= 0, "Steam support requires kernel process handles");
        let fd = unsafe { fs::File::from_raw_fd(fd) };
        ensure!(
            identity(pid).is_some_and(|i| i.0 == birth),
            "Steam helper process changed"
        );
        Ok(Self { pid, birth, fd })
    }
    fn alive(&self) -> bool {
        let mut p = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        unsafe { libc::poll(&mut p, 1, 0) <= 0 }
    }
    fn signal(&self, signal: i32) {
        if self.alive() {
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    self.fd.as_raw_fd(),
                    signal,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
            }
        }
    }
}
pub(crate) struct Processes {
    leader: Process,
    members: Vec<Process>,
    /// The leader is bwrap: it does not forward a stop, and its --die-with-parent kills
    /// the core unannounced when bwrap itself is signalled.
    wrapped: bool,
}
impl Processes {
    pub(crate) fn observations(&mut self) -> Vec<Observation> {
        self.capture();
        std::iter::once(&self.leader)
            .chain(self.members.iter())
            .map(|p| Observation {
                pid: p.pid,
                birth: p.birth,
            })
            .collect()
    }
    pub(crate) fn new(pid: u32, wrapped: bool) -> Result<Self> {
        Ok(Self {
            leader: Process::open(pid)?,
            members: Vec::new(),
            wrapped,
        })
    }
    /// The leader's process group and every descendant by parent chain: a child that
    /// called setsid leaves the group but not the tree.
    pub(crate) fn capture(&mut self) {
        loop {
            if !identity(self.leader.pid).is_some_and(|i| i.0 == self.leader.birth) {
                return;
            }
            let Ok(entries) = fs::read_dir("/proc") else {
                return;
            };
            let before = self.members.len();
            for entry in entries.flatten() {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|v| v.parse::<u32>().ok())
                else {
                    continue;
                };
                if pid == self.leader.pid || self.members.iter().any(|p| p.pid == pid) {
                    continue;
                }
                let known = |parent: u32| {
                    std::iter::once(&self.leader)
                        .chain(self.members.iter())
                        .any(|p| p.pid == parent && p.alive())
                };
                if identity(pid)
                    .is_some_and(|(_, group, parent)| group == self.leader.pid || known(parent))
                    && let Ok(process) = Process::open(pid)
                    // The leader can exit while /proc is being scanned. Confirm it
                    // again before accepting membership in that numeric group.
                    && identity(self.leader.pid).is_some_and(|i| i.0 == self.leader.birth)
                {
                    self.members.push(process);
                }
            }
            // A child listed before its parent in /proc is found on the next pass.
            if self.members.len() == before {
                return;
            }
        }
    }
    pub(crate) fn signal_stop(&mut self) {
        self.capture();
        // Inside bwrap the core is bwrap's own child: it gets the stop and bwrap exits with it.
        let cores = self
            .members
            .iter()
            .filter(|p| identity(p.pid).is_some_and(|i| i.0 == p.birth && i.2 == self.leader.pid))
            .collect::<Vec<_>>();
        if self.wrapped && !cores.is_empty() {
            cores.iter().for_each(|core| core.signal(libc::SIGTERM));
        } else {
            self.leader.signal(libc::SIGTERM);
        }
    }
    pub(crate) fn cleanup(mut self, mut child: Child) -> tokio::sync::oneshot::Receiver<Cleanup> {
        self.signal_stop();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(4);
            while self.leader.alive() && Instant::now() < deadline {
                self.capture();
                let _ = child.try_wait();
                std::thread::sleep(Duration::from_millis(10));
            }
            self.leader.signal(libc::SIGKILL);
            for member in &self.members {
                member.signal(libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            while self.members.iter().any(Process::alive) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            for member in &self.members {
                member.signal(libc::SIGKILL);
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            while (self.leader.alive() || self.members.iter().any(Process::alive))
                && Instant::now() < deadline
            {
                let _ = child.try_wait();
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.try_wait();
            let survivors = std::iter::once(&self.leader)
                .chain(self.members.iter())
                .filter(|p| p.alive())
                .map(|p| Observation {
                    pid: p.pid,
                    birth: p.birth,
                })
                .collect::<Vec<_>>();
            let _ = sender.send(Cleanup {
                complete: survivors.is_empty(),
                survivors,
            });
        });
        receiver
    }
}

/// Ends recorded survivors of a drained core and their trees. Each is matched by start time,
/// never by name or a bare pid. True when none is left.
pub(crate) fn end(survivors: &[Observation]) -> bool {
    let mut trees = survivors
        .iter()
        .filter(|p| p.alive())
        .filter_map(|p| {
            Processes::new(p.pid, false)
                .ok()
                .filter(|t| t.leader.birth == p.birth)
        })
        .collect::<Vec<_>>();
    for tree in &mut trees {
        tree.capture();
        std::iter::once(&tree.leader)
            .chain(tree.members.iter())
            .for_each(|p| p.signal(libc::SIGKILL));
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    let alive = |trees: &[Processes]| {
        trees.iter().any(|t| {
            std::iter::once(&t.leader)
                .chain(t.members.iter())
                .any(Process::alive)
        })
    };
    while alive(&trees) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    !alive(&trees) && !survivors.iter().any(Observation::alive)
}

fn our_processes() -> Vec<u32> {
    fs::read_dir("/proc")
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}
/// Every live descendant of `root`, by parent chain.
pub(crate) fn descendants(root: u32) -> Vec<u32> {
    let parents = our_processes()
        .into_iter()
        .filter_map(|pid| identity(pid).map(|i| (pid, i.2)))
        .collect::<Vec<_>>();
    let mut found = vec![root];
    let mut next = 0;
    while next < found.len() {
        let parent = found[next];
        found.extend(
            parents
                .iter()
                .filter(|(pid, ppid)| *ppid == parent && !found.contains(pid))
                .map(|(pid, _)| *pid)
                .collect::<Vec<_>>(),
        );
        next += 1;
    }
    found.remove(0);
    found
}
/// Our processes with a listening TCP socket on `port` (IPv4 or IPv6).
pub(crate) fn listeners(port: u16) -> Vec<u32> {
    let inodes = ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .flat_map(|table| {
            table
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let fields = line.split_whitespace().collect::<Vec<_>>();
                    let local = u16::from_str_radix(fields.get(1)?.rsplit_once(':')?.1, 16).ok()?;
                    let inode = fields.get(9)?.to_string();
                    (local == port && *fields.get(3)? == "0A").then_some(inode)
                })
                .collect::<Vec<_>>()
        })
        .map(|inode| format!("socket:[{inode}]"))
        .collect::<Vec<_>>();
    if inodes.is_empty() {
        return Vec::new();
    }
    our_processes()
        .into_iter()
        .filter(|pid| identity(*pid).is_some())
        .filter(|pid| {
            fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
                fds.flatten().any(|fd| {
                    fs::read_link(fd.path())
                        .is_ok_and(|link| inodes.iter().any(|i| link.as_os_str() == i.as_str()))
                })
            })
        })
        .collect()
}
/// One log line per descendant of `host` (pid, pgid, sid, start time, command name, kernel
/// wait) and the listeners on the core's port. Never arguments or environments.
pub(crate) fn log_tree(host: u32, port: u16) {
    for pid in descendants(host) {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let (Some(name), Some((_, rest))) = (
            stat.split_once('(')
                .and_then(|(_, v)| v.rsplit_once(')'))
                .map(|v| v.0),
            stat.rsplit_once(')'),
        ) else {
            continue;
        };
        let fields = rest.split_whitespace().collect::<Vec<_>>();
        let field = |i: usize| fields.get(i).copied().unwrap_or("?");
        let wait = fs::read_to_string(format!("/proc/{pid}/wchan")).unwrap_or_default();
        mygs_library::log::line(
            "steam",
            &format!(
                "Steam not started: process pid={pid} ppid={} pgid={} sid={} start={} state={} name={} wchan={}",
                field(1),
                field(2),
                field(3),
                field(19),
                field(0),
                name.escape_debug(),
                if wait.is_empty() { "-" } else { wait.trim() },
            ),
        );
    }
    let owners = listeners(port);
    mygs_library::log::line(
        "steam",
        &format!("Steam not started: port {port} listeners={owners:?}"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_exited_handle_cannot_signal_an_unrelated_replacement_process() {
        let mut first = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let held = Process::open(first.id()).unwrap();
        first.kill().unwrap();
        first.wait().unwrap();
        let mut other = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        held.signal(libc::SIGKILL);
        assert!(other.try_wait().unwrap().is_none());
        other.kill().unwrap();
        other.wait().unwrap();
    }
    /// A leader whose child left the group with setsid and ignores a stop; prints that pid.
    fn leader_with_setsid_child() -> (tokio::process::Child, u32) {
        let mut leader = tokio::process::Command::new("/usr/bin/python3")
            .args(["-c", "import os,signal,time\npid=os.fork()\nif pid==0:\n os.setsid();signal.signal(signal.SIGTERM,signal.SIG_IGN);time.sleep(60);os._exit(0)\nprint(pid,flush=True);time.sleep(60)"])
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut out = std::io::BufReader::new(std::fs::File::from(
            leader.stdout.take().unwrap().into_owned_fd().unwrap(),
        ));
        let mut line = String::new();
        std::io::BufRead::read_line(&mut out, &mut line).unwrap();
        let child: u32 = line.trim().parse().unwrap();
        while identity(child).is_none_or(|i| i.1 != child) {
            std::thread::sleep(Duration::from_millis(5));
        }
        (leader, child)
    }
    #[tokio::test]
    async fn cleanup_ends_a_descendant_that_left_the_process_group() {
        let (leader, escaped) = leader_with_setsid_child();
        let watched = Observation::new(escaped).unwrap();
        assert_eq!(
            identity(escaped).unwrap().1,
            escaped,
            "child is its own group"
        );
        let processes = Processes::new(leader.id().unwrap(), false).unwrap();
        let proof = processes.cleanup(leader).await.unwrap();
        let ended = !watched.alive();
        if !ended {
            Process::open(escaped).unwrap().signal(libc::SIGKILL);
        }
        assert!(
            ended || !proof.complete,
            "a setsid survivor was not reported"
        );
        assert!(ended);
        assert!(proof.complete);
    }
    #[tokio::test]
    async fn recorded_survivors_end_with_their_tree_and_diagnostics_list_descendants() {
        let (mut leader, escaped) = leader_with_setsid_child();
        let pid = leader.id().unwrap();
        assert!(descendants(std::process::id()).contains(&escaped));
        log_tree(std::process::id(), 9);
        // A survivor whose start time does not match is never touched.
        let stale = Observation { pid, birth: 1 };
        assert!(end(&[stale]));
        assert!(Observation::new(pid).unwrap().alive());
        assert!(end(&[Observation::new(pid).unwrap()]));
        assert!(Observation::new(escaped).is_none_or(|p| !p.alive()));
        let _ = leader.wait().await;
    }
}
