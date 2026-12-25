//! The controller's own audio output at full level while a game plays on it. The desktop
//! gives a new output its own default volume (40% on Fedora), which would scale the
//! speaker and the haptics the game sends; the game's settings decide the level, not the
//! device a controller happens to be plugged into.
//!
//! Uses PipeWire's own tools (`pw-dump`, `wpctl`); without them the level is left alone.
//! They run on one worker thread, in the order asked, so raising never blocks the caller
//! and a restore cannot overtake a newer raise. Holds are counted per output: the former
//! level comes back when the last one is dropped, on the output that carries the name
//! then (it gets a new id when the controller is plugged in again).
//!
//! Limits: a killed process, or an output that is gone at the last drop, leaves the level
//! at full, and the desktop remembers that level for the device.
use std::io::{ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

/// How long a drop waits for its restore, so a normal exit does not lose it and a tool
/// that hangs cannot hold the exit.
const RESTORE_WAIT: Duration = Duration::from_secs(2);
const TOOL_TIMEOUT: Duration = Duration::from_millis(750);
const MAX_TOOL_OUTPUT: usize = 2 * 1024 * 1024;

/// The id of the audio sink PipeWire describes as `name` (SDL's device name), in
/// `pw-dump` output.
fn sink_id(dump: &str, name: &str) -> Option<String> {
    let objects: serde_json::Value = serde_json::from_str(dump).ok()?;
    objects.as_array()?.iter().find_map(|object| {
        let props = &object["info"]["props"];
        (props["media.class"] == "Audio/Sink" && props["node.description"] == name)
            .then(|| object["id"].as_u64())?
            .map(|id| id.to_string())
    })
}
/// `wpctl get-volume` prints `Volume: 0.40`, with ` [MUTED]` after it when muted.
fn volume(text: &str) -> Option<f32> {
    text.split_whitespace().nth(1)?.parse().ok()
}
/// Drain output while the tool runs. Wait for EOF before reaping, so its group
/// can still be stopped if a descendant is holding the output open.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let (mut output, writer) = UnixStream::pair().ok()?;
    output.set_nonblocking(true).ok()?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + TOOL_TIMEOUT;
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    while Instant::now() < deadline {
        match output.read(&mut buffer) {
            Ok(0) => match child.try_wait() {
                Ok(Some(status)) => {
                    return status
                        .success()
                        .then(|| String::from_utf8_lossy(&bytes).into_owned());
                }
                Ok(None) => {}
                Err(_) => break,
            },
            Ok(size) if bytes.len() + size <= MAX_TOOL_OUTPUT => {
                bytes.extend_from_slice(&buffer[..size]);
                continue;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            _ => break,
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // The child is still unreaped and owns this private group.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    let _ = child.wait();
    None
}

enum Job {
    Hold(String),
    /// The sender hears when the release is done.
    Release(String, mpsc::Sender<()>),
}
/// One held output: its name, its holders, and the level to put back (None: it was
/// already full or could not be changed).
struct Held {
    name: String,
    holders: usize,
    former: Option<f32>,
}
/// The worker's state. `run` is `run` above outside tests.
struct Levels<R> {
    run: R,
    held: Vec<Held>,
}
impl<R: Fn(&str, &[&str]) -> Option<String>> Levels<R> {
    fn id(&self, name: &str) -> Option<String> {
        sink_id(&(self.run)("pw-dump", &[])?, name)
    }
    fn hold(&mut self, name: String) {
        if let Some(held) = self.held.iter_mut().find(|h| h.name == name) {
            held.holders += 1;
            return;
        }
        let former = self.raise(&name);
        self.held.push(Held {
            name,
            holders: 1,
            former,
        });
    }
    fn raise(&self, name: &str) -> Option<f32> {
        let id = self.id(name)?;
        let former = volume(&(self.run)("wpctl", &["get-volume", &id])?)?;
        if former >= 1. {
            return None;
        }
        (self.run)("wpctl", &["set-volume", &id, "1.0"])?;
        eprintln!("MyGS controller audio: output level {former:.2} raised to 1.00 for the game");
        Some(former)
    }
    fn release(&mut self, name: &str) {
        let Some(i) = self.held.iter().position(|h| h.name == name) else {
            return;
        };
        self.held[i].holders -= 1;
        if self.held[i].holders > 0 {
            return;
        }
        // The id is looked up again: the old one may name another node by now.
        if let Some(former) = self.held.remove(i).former
            && let Some(id) = self.id(name)
        {
            let _ = (self.run)("wpctl", &["set-volume", &id, &former.to_string()]);
        }
    }
}
/// Starts a worker; it ends when every sender is gone. If it cannot start, jobs go
/// nowhere and the level is left alone.
fn worker(run: impl Fn(&str, &[&str]) -> Option<String> + Send + 'static) -> mpsc::Sender<Job> {
    let (jobs, queue) = mpsc::channel();
    let work = move || {
        let mut levels = Levels { run, held: vec![] };
        for job in queue {
            match job {
                Job::Hold(name) => levels.hold(name),
                Job::Release(name, done) => {
                    levels.release(&name);
                    let _ = done.send(());
                }
            }
        }
    };
    let _ = std::thread::Builder::new()
        .name("mygs-controller-volume".into())
        .spawn(work);
    jobs
}

/// Holds an output at full volume; dropping the last hold puts the former volume back.
pub struct FullVolume {
    name: String,
    jobs: mpsc::Sender<Job>,
}
impl FullVolume {
    /// Never blocks: the level is raised on the worker.
    pub fn hold(name: &str) -> Self {
        static WORKER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
        Self::with(WORKER.get_or_init(|| worker(run)).clone(), name)
    }
    fn with(jobs: mpsc::Sender<Job>, name: &str) -> Self {
        let _ = jobs.send(Job::Hold(name.into()));
        Self {
            name: name.into(),
            jobs,
        }
    }
}
impl Drop for FullVolume {
    /// Waits for the restore (`RESTORE_WAIT` at most): drop it off a timing-critical thread.
    fn drop(&mut self) {
        let (done, wait) = mpsc::channel();
        let name = std::mem::take(&mut self.name);
        if self.jobs.send(Job::Release(name, done)).is_ok() {
            let _ = wait.recv_timeout(RESTORE_WAIT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_stalled_tool_is_reaped_and_the_worker_runs_the_next_job() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let tool_pid = pid_file.clone();
        let worker = worker(move |program, _| match program {
            "pw-dump" => run(
                "sh",
                &[
                    "-c",
                    "echo $$ > \"$1\"; exec sleep 3",
                    "fixture",
                    tool_pid.to_str().unwrap(),
                ],
            ),
            _ => unreachable!(),
        });
        worker.send(Job::Hold("DualSense".into())).unwrap();
        let (done, wait) = mpsc::channel();
        worker.send(Job::Release("DualSense".into(), done)).unwrap();
        wait.recv_timeout(RESTORE_WAIT)
            .expect("volume worker stalled");
        let pid: libc::pid_t = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        assert_eq!(
            run("printf", &["Volume: 0.40"]).as_deref(),
            Some("Volume: 0.40")
        );
    }

    #[test]
    fn tool_output_is_drained_up_to_its_limit() {
        let limit = MAX_TOOL_OUTPUT.to_string();
        let over = (MAX_TOOL_OUTPUT + 1).to_string();
        assert_eq!(
            run("head", &["-c", &limit, "/dev/zero"]).map(|out| out.len()),
            Some(MAX_TOOL_OUTPUT)
        );
        assert!(run("head", &["-c", &over, "/dev/zero"]).is_none());
    }

    const DUMP: &str = r#"[
        {"id": 55, "type": "PipeWire:Interface:Node", "info": {"props":
            {"media.class": "Audio/Sink", "node.description": "Speaker"}}},
        {"id": 84, "type": "PipeWire:Interface:Device", "info": {"props":
            {"device.description": "DualSense"}}},
        {"id": 86, "type": "PipeWire:Interface:Node", "info": {"props":
            {"media.class": "Audio/Source", "node.description": "DualSense"}}},
        {"id": 85, "type": "PipeWire:Interface:Node", "info": {"props":
            {"media.class": "Audio/Sink", "node.description": "DualSense"}}}
    ]"#;

    #[test]
    fn the_sink_is_found_by_its_description_and_the_volume_is_read() {
        assert_eq!(sink_id(DUMP, "DualSense").as_deref(), Some("85"));
        assert_eq!(sink_id(DUMP, "Missing"), None);
        assert_eq!(sink_id("not json", "DualSense"), None);
        assert_eq!(volume("Volume: 0.40\n"), Some(0.4));
        assert_eq!(volume("Volume: 1.00 [MUTED]\n"), Some(1.));
        assert_eq!(volume(""), None);
    }

    /// PipeWire with one DualSense sink at 0.40; `dump` is what `pw-dump` prints now.
    #[derive(Clone)]
    struct Desktop {
        level: Arc<Mutex<f32>>,
        dump: Arc<Mutex<String>>,
        sets: Arc<Mutex<Vec<String>>>,
    }
    impl Desktop {
        fn new() -> Self {
            Self {
                level: Arc::new(Mutex::new(0.4)),
                dump: Arc::new(Mutex::new(DUMP.into())),
                sets: Arc::default(),
            }
        }
        fn run(&self, program: &str, args: &[&str]) -> Option<String> {
            match (program, args) {
                ("pw-dump", _) => Some(self.dump.lock().unwrap().clone()),
                ("wpctl", ["get-volume", _]) => {
                    Some(format!("Volume: {:.2}\n", self.level.lock().unwrap()))
                }
                ("wpctl", ["set-volume", id, level]) => {
                    *self.level.lock().unwrap() = level.parse().ok()?;
                    self.sets.lock().unwrap().push(format!("{id} {level}"));
                    Some(String::new())
                }
                _ => None,
            }
        }
        fn levels(&self) -> Levels<impl Fn(&str, &[&str]) -> Option<String> + use<>> {
            let desktop = self.clone();
            Levels {
                run: move |program: &str, args: &[&str]| desktop.run(program, args),
                held: vec![],
            }
        }
        fn sets(&self) -> Vec<String> {
            self.sets.lock().unwrap().clone()
        }
    }

    #[test]
    fn two_holds_of_one_output_raise_once_and_restore_after_the_last() {
        let desktop = Desktop::new();
        let mut levels = desktop.levels();
        levels.hold("DualSense".into());
        levels.hold("DualSense".into());
        // In either order: an old speaker may be dropped after its replacement opened.
        levels.release("DualSense");
        assert_eq!(desktop.sets(), ["85 1.0"], "the second holder still plays");
        levels.release("DualSense");
        assert_eq!(desktop.sets(), ["85 1.0", "85 0.4"]);
        levels.release("DualSense");
        assert_eq!(desktop.sets().len(), 2, "nothing held, nothing set");
    }

    #[test]
    fn the_restore_follows_the_name_and_never_touches_a_reused_id() {
        let desktop = Desktop::new();
        let mut levels = desktop.levels();
        levels.hold("DualSense".into());
        // Plugged in again: the same output under a new id.
        *desktop.dump.lock().unwrap() = DUMP.replace("\"id\": 85", "\"id\": 91");
        levels.release("DualSense");
        assert_eq!(desktop.sets(), ["85 1.0", "91 0.4"]);
        // Gone at the last drop: id 85 may be another node now, so nothing is set.
        levels.hold("DualSense".into());
        *desktop.dump.lock().unwrap() = "[]".into();
        levels.release("DualSense");
        assert_eq!(desktop.sets().len(), 3);
    }

    #[test]
    fn an_output_already_full_or_unknown_is_left_alone() {
        let desktop = Desktop::new();
        *desktop.level.lock().unwrap() = 1.;
        let mut levels = desktop.levels();
        levels.hold("DualSense".into());
        levels.hold("Missing".into());
        levels.release("DualSense");
        levels.release("Missing");
        assert!(desktop.sets().is_empty());
    }

    #[test]
    fn a_slow_volume_tool_does_not_hold_the_caller_and_a_drop_waits_for_its_restore() {
        let desktop = Desktop::new();
        let (go, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let tools = desktop.clone();
        let jobs = worker(move |program, args| {
            if program == "pw-dump" {
                let _ = gate.lock().unwrap().recv(); // a slow tool
            }
            tools.run(program, args)
        });
        // `with` returns while the first `pw-dump` is still running.
        let held = FullVolume::with(jobs, "DualSense");
        assert!(desktop.sets().is_empty());
        go.send(()).unwrap(); // the raise
        go.send(()).unwrap(); // the restore
        drop(held);
        assert_eq!(desktop.sets(), ["85 1.0", "85 0.4"]);
    }
}
