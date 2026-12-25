//! Readiness events from the private compositor.
use std::{
    os::fd::{AsRawFd, OwnedFd, RawFd},
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::unix::pipe,
    process::Command,
    sync::{oneshot, watch},
    task::JoinHandle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameReadyState {
    Waiting,
    Mapped,
    Presented,
}

/// Owns the read end and its drain task for the compositor's lifetime.
pub struct ReadyEvents {
    state: watch::Receiver<GameReadyState>,
    output: OutputWaiter,
    window: WindowSize,
    drain: Option<JoinHandle<()>>,
}

/// The focused game window's own size (`window-size`), with the window it belongs to.
type WindowSize = Arc<Mutex<Option<(u64, (u32, u32))>>>;

/// Keeps the latest `window-size`; a new mapped or focused window drops another window's.
fn track_window(window: &WindowSize, event: &Event) {
    let mut size = window.lock().unwrap();
    match *event {
        Event::WindowSize {
            window,
            width,
            height,
        } => *size = Some((window, (width, height))),
        Event::Mapped { window, .. } | Event::Focus { window } => {
            size.take_if(|(seen, _)| *seen != window);
        }
        _ => {}
    }
}

type OutputWaiter = Arc<Mutex<Option<(u32, oneshot::Sender<OutputModeAck>)>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputModeRefusal {
    Hdr,
    InvalidMode,
    PipeWire,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputModeAck {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub refresh: u32,
    pub hdr: u32,
    pub result: Result<(), OutputModeRefusal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputModeAckError {
    Timeout,
    Disconnected,
}

pub struct PendingOutputMode(oneshot::Receiver<OutputModeAck>);

impl PendingOutputMode {
    pub async fn wait(self, timeout: Duration) -> Result<OutputModeAck, OutputModeAckError> {
        tokio::time::timeout(timeout, self.0)
            .await
            .map_err(|_| OutputModeAckError::Timeout)?
            .map_err(|_| OutputModeAckError::Disconnected)
    }
}

fn deliver_output(output: &OutputWaiter, ack: OutputModeAck) {
    let mut waiter = output.lock().unwrap();
    if waiter.as_ref().is_some_and(|(seq, _)| *seq == ack.seq)
        && let Some((_, send)) = waiter.take()
    {
        let _ = send.send(ack);
    }
}

impl ReadyEvents {
    /// An already playing game has its own socket reader. Feed complete lines including LF.
    pub fn adopted() -> (Self, impl Fn(&[u8]) + Send + 'static) {
        let (_, state) = watch::channel(GameReadyState::Presented);
        let output = OutputWaiter::default();
        let window = WindowSize::default();
        let events = Self {
            state,
            output: output.clone(),
            window: window.clone(),
            drain: None,
        };
        (events, move |line| match parse_line(line) {
            Some(Event::OutputMode(ack)) => deliver_output(&output, ack),
            Some(event) => track_window(&window, &event),
            None => {}
        })
    }

    /// The focused game window's own size, once the compositor reported one for it: the
    /// content surface of a native Wayland window, the X geometry of an Xwayland one.
    pub fn window_size(&self) -> Option<(u32, u32)> {
        self.window.lock().unwrap().map(|(_, size)| size)
    }

    pub fn subscribe(&self) -> watch::Receiver<GameReadyState> {
        self.state.clone()
    }

    /// Register before writing the X property. The host serializes live mode changes.
    pub fn expect_output_mode(&self, seq: u32) -> PendingOutputMode {
        let (send, receive) = oneshot::channel();
        *self.output.lock().unwrap() = Some((seq, send));
        PendingOutputMode(receive)
    }

    /// Events of the compositor `command` starts, which must be `supported`. The caller keeps
    /// the descriptor until the command has spawned.
    pub fn connect(command: &mut Command) -> std::io::Result<(Self, OwnedFd)> {
        let (writer, reader) = pipe::pipe()?;
        let writer = writer.into_nonblocking_fd()?;
        let fd = writer.as_raw_fd();
        command.env("MYGS_EVENT_FD", fd.to_string());
        // The caller keeps writer alive through spawn. The compositor restores CLOEXEC
        // before starting any of its own children.
        inherit_in_child(command, fd);
        let (state, receiver) = watch::channel(GameReadyState::Waiting);
        let output = OutputWaiter::default();
        let window = WindowSize::default();
        let drain = tokio::spawn(drain(reader, state, output.clone(), window.clone()));
        Ok((
            Self {
                state: receiver,
                output,
                window,
                drain: Some(drain),
            },
            writer,
        ))
    }
}

/// Only the child loses CLOEXEC on `fd`, so concurrent spawns cannot inherit it. The caller
/// keeps `fd` open until the command has spawned.
pub(super) fn inherit_in_child(command: &mut Command, fd: RawFd) {
    // SAFETY: fcntl is async-signal-safe and touches only this descriptor in the child.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

impl Drop for ReadyEvents {
    fn drop(&mut self) {
        if let Some(task) = &self.drain {
            task.abort();
        }
    }
}

/// Opt in only when the binary advertises the protocol, even if a supported build
/// never emits a map event. An unsupported binary gets the legacy launch path.
pub async fn supported(binary: &Path) -> bool {
    let probe = async {
        let mut child = Command::new(binary)
            .arg("--mygs-probe-ready-events")
            .env_remove("MYGS_EVENT_FD")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .expect("piped stdout")
            .take(64)
            .read_to_end(&mut output)
            .await?;
        Ok::<_, std::io::Error>(
            output == b"mygs-ready-events-v1\n" && child.wait().await?.success(),
        )
    };
    tokio::time::timeout(Duration::from_secs(2), probe)
        .await
        .is_ok_and(|result| result.unwrap_or(false))
}

async fn drain(
    mut reader: pipe::Receiver,
    state: watch::Sender<GameReadyState>,
    output: OutputWaiter,
    window: WindowSize,
) {
    let mut chunk = [0; 512];
    let mut line = [0; 128];
    let mut len = 0;
    while let Ok(n @ 1..) = reader.read(&mut chunk).await {
        for &byte in &chunk[..n] {
            if len < line.len() {
                line[len] = byte;
                len += 1;
            }
            if byte == b'\n' {
                // Oversized lines stay discarded until their newline. The compositor
                // writes shorter records, and EOF never completes a partial record.
                if len < line.len() {
                    let event = parse_line(&line[..len]);
                    if let Some(event) = &event {
                        track_window(&window, event);
                    }
                    match event {
                        Some(Event::Mapped { window, pid, .. }) => {
                            let changed = state.send_if_modified(|state| {
                                if *state != GameReadyState::Waiting {
                                    return false;
                                }
                                *state = GameReadyState::Mapped;
                                true
                            });
                            if changed {
                                mygs_library::log::line(
                                    "media",
                                    &format!(
                                        "MyGS game ready event=mapped window={window} pid={pid}"
                                    ),
                                );
                            }
                        }
                        // A presented frame proves mapping even if that line was dropped.
                        Some(Event::FirstFrame { window, .. }) => {
                            let changed = state.send_if_modified(|state| {
                                let changed = *state != GameReadyState::Presented;
                                *state = GameReadyState::Presented;
                                changed
                            });
                            if changed {
                                mygs_library::log::line(
                                    "media",
                                    &format!("MyGS game ready event=first-frame window={window}"),
                                );
                            }
                        }
                        Some(Event::OutputMode(ack)) => {
                            deliver_output(&output, ack);
                        }
                        Some(Event::Focus { .. } | Event::WindowSize { .. }) | None => {}
                    }
                }
                len = 0;
            }
        }
    }
    output.lock().unwrap().take();
}
#[derive(Debug, PartialEq, Eq)]
enum Event {
    Mapped {
        window: u64,
        pid: i32,
        appid: u32,
    },
    FirstFrame {
        window: u64,
        time: u64,
    },
    Focus {
        window: u64,
    },
    WindowSize {
        window: u64,
        width: u32,
        height: u32,
    },
    OutputMode(OutputModeAck),
}

fn parse_line(line: &[u8]) -> Option<Event> {
    let fields = std::str::from_utf8(line).ok()?.strip_suffix('\n')?;
    let mut fields = fields.split(' ');
    let kind = fields.next()?;
    if kind == "output-mode" {
        let seq = fields.next()?.strip_prefix("seq=")?.parse().ok()?;
        let width = fields.next()?.strip_prefix("width=")?.parse().ok()?;
        let height = fields.next()?.strip_prefix("height=")?.parse().ok()?;
        let refresh = fields.next()?.strip_prefix("refresh=")?.parse().ok()?;
        let hdr = fields.next()?.strip_prefix("hdr=")?.parse().ok()?;
        let result = match fields.next()?.strip_prefix("result=")? {
            "applied" => Ok(()),
            "refused:hdr" => Err(OutputModeRefusal::Hdr),
            "refused:pipewire" => Err(OutputModeRefusal::PipeWire),
            "refused:mode" => Err(OutputModeRefusal::InvalidMode),
            other
                if other
                    .strip_prefix("refused:")
                    .is_some_and(|reason| !reason.is_empty()) =>
            {
                Err(OutputModeRefusal::Unknown)
            }
            _ => return None,
        };
        return (fields.next().is_none() && hdr <= 2).then_some(Event::OutputMode(OutputModeAck {
            seq,
            width,
            height,
            refresh,
            hdr,
            result,
        }));
    }
    let window = fields.next()?.strip_prefix("window=")?.parse().ok()?;
    let event = match kind {
        "mapped" if window != 0 => Event::Mapped {
            window,
            pid: fields.next()?.strip_prefix("pid=")?.parse().ok()?,
            appid: fields.next()?.strip_prefix("appid=")?.parse().ok()?,
        },
        "first-frame" if window != 0 => Event::FirstFrame {
            window,
            time: fields.next()?.strip_prefix("t=")?.parse().ok()?,
        },
        "focus" => Event::Focus { window },
        "window-size" if window != 0 => {
            let width = fields.next()?.strip_prefix("width=")?.parse().ok()?;
            let height = fields.next()?.strip_prefix("height=")?.parse().ok()?;
            if width == 0 || height == 0 {
                return None;
            }
            Event::WindowSize {
                window,
                width,
                height,
            }
        }
        _ => return None,
    };
    fields.next().is_none().then_some(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_mode_ack_parses_effective_state_and_typed_refusal() {
        let parsed = parse_line(
            b"output-mode seq=7 width=1920 height=1080 refresh=60 hdr=2 result=applied\n",
        );
        assert_eq!(
            parsed,
            Some(Event::OutputMode(OutputModeAck {
                seq: 7,
                width: 1920,
                height: 1080,
                refresh: 60,
                hdr: 2,
                result: Ok(()),
            }))
        );
        let Some(Event::OutputMode(refused)) = parse_line(
            b"output-mode seq=8 width=1920 height=1080 refresh=60 hdr=1 result=refused:hdr\n",
        ) else {
            panic!("expected refusal")
        };
        assert_eq!(refused.result, Err(OutputModeRefusal::Hdr));
        let Some(Event::OutputMode(unsettled)) = parse_line(
            b"output-mode seq=9 width=1920 height=1080 refresh=60 hdr=1 result=refused:pipewire\n",
        ) else {
            panic!("expected unsettled PipeWire format")
        };
        assert_eq!(unsettled.result, Err(OutputModeRefusal::PipeWire));
        assert!(
            parse_line(
                b"output-mode seq=7 width=1920 height=1080 refresh=60 hdr=3 result=applied\n"
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn output_mode_ack_ignores_stale_sequences_and_times_out() {
        use tokio::io::AsyncWriteExt;
        let mut command = Command::new("/bin/true");
        let (events, writer) = ReadyEvents::connect(&mut command).unwrap();
        let mut writer = pipe::Sender::from_owned_fd(writer).unwrap();
        let waiting = events.expect_output_mode(7);
        writer
            .write_all(b"output-mode seq=6 width=640 height=480 refresh=60 hdr=1 result=applied\n")
            .await
            .unwrap();
        writer
            .write_all(
                b"output-mode seq=7 width=1920 height=1080 refresh=60 hdr=1 result=applied\n",
            )
            .await
            .unwrap();
        writer
            .write_all(b"output-mode seq=6 width=640 height=480 refresh=60 hdr=1 result=applied\n")
            .await
            .unwrap();
        assert_eq!(
            waiting.wait(Duration::from_secs(1)).await.unwrap().width,
            1920
        );
        let missing = events.expect_output_mode(8);
        writer
            .write_all(
                b"output-mode seq=7 width=1920 height=1080 refresh=60 hdr=1 result=applied\n",
            )
            .await
            .unwrap();
        assert_eq!(
            missing.wait(Duration::ZERO).await,
            Err(OutputModeAckError::Timeout)
        );
    }

    #[test]
    fn ready_events_parse_complete_lines() {
        assert_eq!(
            parse_line(b"mapped window=7 pid=-1 appid=0\n"),
            Some(Event::Mapped {
                window: 7,
                pid: -1,
                appid: 0
            })
        );
        assert_eq!(
            parse_line(b"first-frame window=7 t=9876543210\n"),
            Some(Event::FirstFrame {
                window: 7,
                time: 9876543210
            })
        );
        assert_eq!(
            parse_line(b"focus window=0\n"),
            Some(Event::Focus { window: 0 })
        );
    }

    #[tokio::test]
    async fn ready_events_drain_split_records_and_recover_after_oversized_lines() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, reader) = pipe::pipe().unwrap();
        let (state, mut events) = watch::channel(GameReadyState::Waiting);
        let owner = tokio::spawn(drain(
            reader,
            state,
            OutputWaiter::default(),
            WindowSize::default(),
        ));
        writer.write_all(&vec![b'x'; 512]).await.unwrap();
        writer
            .write_all(b"\nfocus window=3\nmapped window=3 pid=")
            .await
            .unwrap();
        writer.write_all(b"15 appid=0\n").await.unwrap();
        events
            .wait_for(|state| *state == GameReadyState::Mapped)
            .await
            .unwrap();
        writer
            .write_all(b"first-frame window=3 t=42\nmapped window=4 pid=15 appid=0\n")
            .await
            .unwrap();
        drop(writer);
        owner.await.unwrap();
        assert_eq!(*events.borrow(), GameReadyState::Presented);
    }

    #[test]
    fn a_window_size_names_its_window_and_a_positive_size() {
        assert_eq!(
            parse_line(b"window-size window=5 width=2412 height=1080\n"),
            Some(Event::WindowSize {
                window: 5,
                width: 2412,
                height: 1080
            })
        );
        for line in [
            &b"window-size window=0 width=2412 height=1080\n"[..],
            b"window-size window=5 width=0 height=1080\n",
            b"window-size window=5 width=2412 height=0\n",
            b"window-size window=5 width=-1 height=1080\n",
            b"window-size window=5 width=2412\n",
            b"window-size window=5 height=1080 width=2412\n",
            b"window-size window=5 width=2412 height=1080 extra=1\n",
            b"window-size window=5 width=2412 height=1080",
        ] {
            assert_eq!(
                parse_line(line),
                None,
                "{:?}",
                String::from_utf8_lossy(line)
            );
        }
    }

    /// The latest size of the focused window is kept; another window mapped or focused drops it.
    #[test]
    fn the_window_size_is_dropped_when_the_game_window_changes() {
        let (events, feed) = ReadyEvents::adopted();
        feed(b"window-size window=5 width=2412 height=1080\n");
        feed(b"window-size window=5 width=3840 height=2160\n");
        assert_eq!(events.window_size(), Some((3840, 2160)));
        feed(b"focus window=5\n");
        assert_eq!(events.window_size(), Some((3840, 2160)));
        feed(b"focus window=6\n");
        assert_eq!(events.window_size(), None);
        feed(b"window-size window=6 width=1920 height=1080\n");
        feed(b"mapped window=7 pid=1 appid=0\n");
        assert_eq!(events.window_size(), None);
    }

    #[tokio::test]
    async fn ready_events_probe_rejects_an_old_compositor() {
        assert!(!supported(Path::new("/bin/true")).await);
    }

    #[tokio::test]
    async fn ready_events_pipe_is_owned_by_the_compositor_session() {
        let mut command = Command::new("/bin/bash");
        command.args([
            "-c",
            r#"printf 'first-frame window=3 t=42\n' >&"$MYGS_EVENT_FD""#,
        ]);
        let (events, writer) = ReadyEvents::connect(&mut command).unwrap();
        let mut child = command.spawn().unwrap();
        drop(writer);
        assert!(child.wait().await.unwrap().success());
        let mut state = events.subscribe();
        state
            .wait_for(|state| *state == GameReadyState::Presented)
            .await
            .unwrap();
    }

    #[test]
    fn ready_events_reject_garbage_and_partial_lines() {
        for line in [
            &b""[..],
            b"mapped window=7 pid=10 appid=0",
            b"first-frame window=7 t=\n",
            b"focus window=garbage\n",
            b"mapped window=7 pid=10 appid=0 extra=5\n",
            b"focus window=4\xff\n",
        ] {
            assert_eq!(parse_line(line), None);
        }
    }
}
