//! Private metrics and live-settings socket for extension games.
use crate::session_feed::{OutputMode, PACKET_LIMIT, SessionChannel};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::ffi::{c_char, c_int};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HELLO_DEADLINE: Duration = Duration::from_secs(90);

fn send(socket: RawFd, packet: &Value) -> Result<()> {
    ensure!(
        try_send(socket, &serde_json::to_vec(packet)?)?,
        "emulator feed send would block"
    );
    Ok(())
}

fn try_send(socket: RawFd, data: &[u8]) -> Result<bool> {
    ensure!(data.len() <= PACKET_LIMIT, "feed packet too large");
    let sent = unsafe {
        libc::send(
            socket,
            data.as_ptr().cast(),
            data.len(),
            libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
        )
    };
    if sent == data.len() as isize {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
    ) {
        return Ok(false);
    }
    bail!("emulator feed send failed: {error}");
}
enum Received {
    Packet(Value, Vec<OwnedFd>),
    Again,
    Closed,
}
fn receive(socket: RawFd) -> Result<Received> {
    let mut bytes = vec![0u8; PACKET_LIMIT];
    let mut control = [0usize; 256 / std::mem::size_of::<usize>()];
    let mut iov = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(&control);
    let count = unsafe {
        libc::recvmsg(
            socket,
            &mut message,
            libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC,
        )
    };
    if count < 0 {
        let error = std::io::Error::last_os_error();
        return match error.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted => Ok(Received::Again),
            _ => Ok(Received::Closed),
        };
    }
    let mut fds = vec![];
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let size = (*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let data = libc::CMSG_DATA(header).cast::<c_int>();
                for i in 0..size / std::mem::size_of::<c_int>() {
                    fds.push(OwnedFd::from_raw_fd(data.add(i).read_unaligned()));
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    ensure!(
        message.msg_flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) == 0,
        "truncated emulator feed packet"
    );
    if count == 0 && fds.is_empty() {
        return Ok(Received::Closed);
    }
    let value: Value =
        serde_json::from_slice(&bytes[..count as usize]).context("invalid feed JSON")?;
    ensure!(value.is_object(), "feed packet is not an object");
    Ok(Received::Packet(value, fds))
}
fn same_user(socket: RawFd) -> bool {
    mss_media::peer_cred(socket).is_some_and(|peer| peer.uid == unsafe { libc::geteuid() })
}
fn poll_in(socket: RawFd, timeout_ms: i32) -> bool {
    let mut fd = libc::pollfd {
        fd: socket,
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut fd, 1, timeout_ms) > 0 }
}

struct Shared {
    stop: AtomicBool,
    local: bool,
    session: SessionChannel,
    /// How long a metrics-only connection may stay silent before its hello.
    hello_deadline: Duration,
    /// Wanted `metrics.subscribe` (keys, interval) and a change counter.
    subscription: Mutex<(Vec<String>, u32, u64)>,
    /// Latest subscribed values from the game's `metrics` messages.
    metrics: Mutex<serde_json::Map<String, Value>>,
    /// Counts accepted `metrics` messages, so a reader can tell new data from a repeat.
    metrics_seq: AtomicU64,
}

pub struct MetricsFeed {
    shared: Arc<Shared>,
    directory: PathBuf,
    socket: PathBuf,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl std::fmt::Debug for MetricsFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetricsFeed")
            .field("socket", &self.socket)
            .finish()
    }
}

impl MetricsFeed {
    /// Session socket for a game streamed through Streamscope.
    pub fn bind_metrics(parent: &Path) -> Result<Self> {
        Self::bind_for(parent, false, HELLO_DEADLINE)
    }

    /// Frame-less session socket for local play.
    pub fn bind_local(parent: &Path) -> Result<Self> {
        Self::bind_for(parent, true, HELLO_DEADLINE)
    }

    pub fn session_channel(&self) -> SessionChannel {
        self.shared.session.clone()
    }

    fn bind_for(parent: &Path, local: bool, hello_deadline: Duration) -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let directory = parent.join(format!("mygs-feed-{}-{unique}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let socket = directory.join("feed.sock");
        let path = std::ffi::CString::new(socket.as_os_str().as_encoded_bytes())?;
        ensure!(path.as_bytes().len() < 108, "feed socket path too long");
        let listener = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
            )
        };
        ensure!(
            listener >= 0,
            "feed socket: {}",
            std::io::Error::last_os_error()
        );
        let listener = unsafe { OwnedFd::from_raw_fd(listener) };
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (out, byte) in address.sun_path.iter_mut().zip(path.as_bytes_with_nul()) {
            *out = *byte as c_char;
        }
        let bound = unsafe {
            libc::bind(
                listener.as_raw_fd(),
                (&address as *const libc::sockaddr_un).cast(),
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            ) == 0
                && libc::chmod(path.as_ptr(), 0o600) == 0
                && libc::listen(listener.as_raw_fd(), 1) == 0
        };
        if !bound {
            let error = std::io::Error::last_os_error();
            let _ = std::fs::remove_dir_all(&directory);
            bail!("feed socket bind: {error}");
        }
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            local,
            session: SessionChannel::new(!local),
            hello_deadline,
            subscription: Mutex::new((Vec::new(), 250, 0)),
            metrics: Mutex::new(serde_json::Map::new()),
            metrics_seq: AtomicU64::new(0),
        });
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("mygs-session-feed".into())
            .spawn(move || run(&worker, listener))?;
        Ok(Self {
            shared,
            directory,
            socket,
            thread: Some(thread),
        })
    }
    pub fn socket(&self) -> &Path {
        &self.socket
    }
    /// Ask the game for `keys` every `interval_ms` (at least 250); sent once a session is
    /// accepted and again on every change. Empty `keys` clears the subscription.
    pub fn subscribe(&self, keys: Vec<String>, interval_ms: u32) {
        let mut s = self.shared.subscription.lock().unwrap();
        s.0 = keys;
        s.1 = interval_ms.max(250);
        s.2 += 1;
        self.shared
            .metrics
            .lock()
            .unwrap()
            .retain(|k, _| s.0.contains(k));
    }
    /// Latest values of subscribed keys the game reported.
    pub fn metrics(&self) -> serde_json::Map<String, Value> {
        self.shared.metrics.lock().unwrap().clone()
    }
    /// Bumps on every `metrics` message from the game, so a repeated value still counts as new.
    pub fn metrics_seq(&self) -> u64 {
        self.shared.metrics_seq.load(Ordering::Relaxed)
    }
}
impl Drop for MetricsFeed {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn run(shared: &Shared, listener: OwnedFd) {
    while !shared.stop.load(Ordering::Acquire) {
        if !poll_in(listener.as_raw_fd(), 100) {
            continue;
        }
        let peer = unsafe {
            libc::accept4(
                listener.as_raw_fd(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                libc::SOCK_CLOEXEC,
            )
        };
        if peer < 0 {
            continue;
        }
        let peer = unsafe { OwnedFd::from_raw_fd(peer) };
        if !same_user(peer.as_raw_fd()) {
            continue;
        }
        let channel = &shared.session;
        let generation = channel.connect();
        let served = serve(shared, peer.as_raw_fd(), channel, generation);
        channel.disconnect(generation);
        if let Err(error) = served {
            eprintln!("MyGS session feed connection ended: {error:#}");
        }
    }
}

fn serve(shared: &Shared, socket: RawFd, channel: &SessionChannel, generation: u64) -> Result<()> {
    send(socket, &json!({"type":"welcome","version":2}))?;
    let mut version = None;
    let mut sent_subscription = 0u64;
    let mut sent_state = None;
    let connected = Instant::now();
    while !shared.stop.load(Ordering::Acquire) {
        if version.is_none() && connected.elapsed() > shared.hello_deadline {
            bail!(
                "a frame-less session sent no hello within {}s",
                shared.hello_deadline.as_secs()
            );
        }
        if version.is_some() {
            {
                let (keys, interval, change) = &*shared.subscription.lock().unwrap();
                if *change != sent_subscription
                    && try_send(
                        socket,
                        &serde_json::to_vec(&json!({
                            "type":"metrics.subscribe","keys":keys,"interval_ms":interval
                        }))?,
                    )?
                {
                    sent_subscription = *change;
                }
            }
            if version == Some(2) {
                if let Some(paused) = channel.paused()
                    && sent_state != Some(paused)
                    && try_send(
                        socket,
                        &serde_json::to_vec(&json!({
                            "type":"session.state","state":if paused { "paused" } else { "resumed" }
                        }))?,
                    )?
                {
                    sent_state = Some(paused);
                }
                channel.drain_apply(generation, |packet| {
                    // Process input already queued by the producer before taking the dispatch baseline.
                    if poll_in(socket, 0) {
                        return Ok(false);
                    }
                    try_send(socket, packet)
                })?;
            }
        }

        if !poll_in(socket, 20) {
            continue;
        }
        let (packet, fds) = match receive(socket)? {
            Received::Again => continue,
            Received::Closed => return Ok(()),
            Received::Packet(packet, fds) => (packet, fds),
        };
        // A frame hello (an adapter from before this change) is refused, not dropped: the adapter then
        // sends a frame-less hello instead of reconnecting for frames forever.
        if packet["type"] == "hello" && packet["frames"] != false {
            let reason = if shared.local { "local" } else { "frames" };
            send(
                socket,
                &json!({"type":"refused","version":2,"reason":reason}),
            )?;
            continue;
        }
        ensure!(fds.is_empty(), "session packets cannot carry descriptors");

        match packet["type"].as_str() {
            Some("hello") => {
                let hello = packet["version"]
                    .as_u64()
                    .filter(|v| matches!(v, 1 | 2))
                    .context("invalid session hello version")? as u32;
                ensure!(packet["frames"] == false, "expected a frame-less hello");
                ensure!(
                    version.is_none_or(|accepted| accepted == hello),
                    "producer hello changed version"
                );
                channel.accept(generation, hello);
                send(
                    socket,
                    &json!({"type":"accepted","version":hello,"frames":false}),
                )?;
                version = Some(hello);
            }
            // Values count only once a hello was accepted.
            Some("metrics") if version.is_some() => {
                let subscribed = shared.subscription.lock().unwrap();
                if let Some(values) = packet["values"].as_object() {
                    let mut latest = shared.metrics.lock().unwrap();
                    for (k, v) in values.iter().filter(|(k, _)| subscribed.0.contains(k)) {
                        latest.insert(k.clone(), v.clone());
                    }
                    shared.metrics_seq.fetch_add(1, Ordering::Relaxed);
                }
            }
            Some("settings.applied") if version == Some(2) => {
                channel.reply(generation, &packet);
            }
            Some("output") if version == Some(2) => {
                if let Some(mode) = OutputMode::parse(&packet) {
                    channel.record_output(generation, mode);
                }
            }
            Some("frame") => bail!("session feeds do not carry frames"),
            // Producer status and controller feedback are not used by this host.
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn connect(path: &Path) -> OwnedFd {
        let fd =
            unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0) };
        assert!(fd >= 0);
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (out, byte) in address
            .sun_path
            .iter_mut()
            .zip(path.as_os_str().as_encoded_bytes())
        {
            *out = *byte as c_char;
        }
        let size = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        assert_eq!(
            unsafe {
                libc::connect(
                    fd.as_raw_fd(),
                    (&address as *const libc::sockaddr_un).cast(),
                    size,
                )
            },
            0
        );
        fd
    }
    /// Next packet within two seconds; `None` once the feed closed the connection.
    fn next(fd: &OwnedFd) -> Option<Value> {
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if !poll_in(fd.as_raw_fd(), 50) {
                continue;
            }
            match receive(fd.as_raw_fd()).unwrap() {
                Received::Packet(value, _) => return Some(value),
                Received::Closed => return None,
                Received::Again => {}
            }
        }
        panic!("no packet from the feed")
    }
    #[test]
    fn metrics_only_hello_is_accepted_and_serves_subscriptions() {
        let dir = tempfile::tempdir().unwrap();
        let feed = MetricsFeed::bind_metrics(dir.path()).unwrap();
        // A frame hello (or one without "frames": false) is refused, and the same connection
        // then goes on frame-less, as a released protocol 2 adapter does.
        let game = connect(feed.socket());
        assert_eq!(next(&game).unwrap()["type"], "welcome");
        let frames = json!({"type":"hello","version":2,"frames":true});
        let read = send_with_fds(&game, &serde_json::to_vec(&frames).unwrap(), 9);
        expect(
            &game,
            json!({"type":"refused","version":2,"reason":"frames"}),
        );
        assert_fds_closed(&read);
        send(game.as_raw_fd(), &json!({"type":"hello","version":1})).unwrap();
        expect(
            &game,
            json!({"type":"refused","version":2,"reason":"frames"}),
        );
        send(
            game.as_raw_fd(),
            &json!({"type":"hello","version":1,"frames":false}),
        )
        .unwrap();
        assert_eq!(
            next(&game).unwrap(),
            json!({"type":"accepted","version":1,"frames":false})
        );
        feed.subscribe(vec!["game_fps".into()], 100);
        assert_eq!(
            next(&game).unwrap(),
            json!({"type":"metrics.subscribe","keys":["game_fps"],"interval_ms":250})
        );
        send(
            game.as_raw_fd(),
            &json!({"type":"metrics","t_ms":1,"values":{"game_fps":59.9,"other":1}}),
        )
        .unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while feed.metrics().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            Value::Object(feed.metrics()),
            json!({"game_fps":59.9}),
            "unsubscribed keys are dropped"
        );
        // Frames are an error on a metrics-only session.
        send(
            game.as_raw_fd(),
            &json!({"type":"frame","epoch":1,"slot":0,"sequence":1,"pts_ns":1}),
        )
        .unwrap();
        assert!(next(&game).is_none());
    }
    #[test]
    fn silent_metrics_connection_is_dropped_and_its_values_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let feed = MetricsFeed::bind_for(dir.path(), false, Duration::from_millis(300)).unwrap();
        feed.subscribe(vec!["game_fps".into()], 250);
        let silent = connect(feed.socket());
        assert_eq!(next(&silent).unwrap()["type"], "welcome");
        // Values before an accepted hello are ignored.
        send(
            silent.as_raw_fd(),
            &json!({"type":"metrics","t_ms":1,"values":{"game_fps":1}}),
        )
        .unwrap();
        assert!(
            next(&silent).is_none(),
            "no hello within the deadline drops the connection"
        );
        assert!(feed.metrics().is_empty());
        // The producer slot is free again.
        let game = connect(feed.socket());
        assert_eq!(next(&game).unwrap()["type"], "welcome");
        send(
            game.as_raw_fd(),
            &json!({"type":"hello","version":1,"frames":false}),
        )
        .unwrap();
        assert_eq!(next(&game).unwrap()["type"], "accepted");
    }
    fn expect(fd: &OwnedFd, packet: Value) {
        assert_eq!(next(fd), Some(packet));
    }

    fn emit(fd: &OwnedFd, packet: Value) {
        send(fd.as_raw_fd(), &packet).unwrap();
    }

    fn connect_v2(feed: &MetricsFeed) -> OwnedFd {
        let fd = connect(feed.socket());
        expect(&fd, json!({"type":"welcome","version":2}));
        emit(&fd, json!({"type":"hello","version":2,"frames":false}));
        expect(&fd, json!({"type":"accepted","version":2,"frames":false}));
        fd
    }

    #[test]
    fn session_v2_legacy_and_layer_handshakes_preserve_version_rules() {
        use crate::ApplyError;

        let dir = tempfile::tempdir().unwrap();
        let feed = MetricsFeed::bind_metrics(dir.path()).unwrap();
        let channel = feed.session_channel();
        assert_eq!(channel.version(), None);
        let legacy = connect(feed.socket());
        expect(&legacy, json!({"type":"welcome","version":2}));
        emit(&legacy, json!({"type":"hello","version":1,"frames":false}));
        expect(
            &legacy,
            json!({"type":"accepted","version":1,"frames":false}),
        );
        assert_eq!(channel.version(), Some(1));
        assert_eq!(
            channel.begin_apply(serde_json::Map::new()).err(),
            Some(ApplyError::Unavailable)
        );
        assert!(!poll_in(legacy.as_raw_fd(), 60));

        let local_feed = MetricsFeed::bind_local(dir.path()).unwrap();
        let local = connect(local_feed.socket());
        expect(&local, json!({"type":"welcome","version":2}));
        let frames = json!({"type":"hello","version":2,"frames":true});
        let read = send_with_fds(&local, &serde_json::to_vec(&frames).unwrap(), 9);
        expect(
            &local,
            json!({"type":"refused","version":2,"reason":"local"}),
        );
        assert_fds_closed(&read);
        emit(&local, json!({"type":"hello","version":2,"frames":false}));
        expect(
            &local,
            json!({"type":"accepted","version":2,"frames":false}),
        );
        assert_eq!(local_feed.session_channel().version(), Some(2));
    }

    #[tokio::test]
    async fn session_v2_drains_apply_and_state_without_a_metrics_change() {
        use crate::ApplyError;

        let dir = tempfile::tempdir().unwrap();
        let feed = MetricsFeed::bind_metrics(dir.path()).unwrap();
        let game = connect_v2(&feed);
        let channel = feed.session_channel();
        let values = json!({"display.fps":30,"speed":2})
            .as_object()
            .unwrap()
            .clone();
        let mut pending = channel.begin_apply(values.clone()).unwrap();
        expect(
            &game,
            json!({"type":"settings.apply","id":1,"values":{"display.fps":30,"speed":2}}),
        );
        assert_eq!(
            channel.begin_apply(values.clone()).err(),
            Some(ApplyError::Busy)
        );

        emit(
            &game,
            json!({"type":"settings.applied","id":1,"applied":{"display.fps":30},"values":{"speed":2},"refused":{}}),
        );
        let reply = pending.applied().await.unwrap();
        assert_eq!(reply.applied.fps, Some(30));
        assert_eq!(reply.values["speed"], 2);
        assert!(reply.refused.is_empty());
        drop(pending);
        let next_apply = channel.begin_apply(values).unwrap();
        expect(
            &game,
            json!({"type":"settings.apply","id":2,"values":{"display.fps":30,"speed":2}}),
        );
        drop(next_apply);

        feed.subscribe(vec!["game_fps".into()], 100);
        expect(
            &game,
            json!({"type":"metrics.subscribe","keys":["game_fps"],"interval_ms":250}),
        );
        channel.set_paused(true);
        expect(&game, json!({"type":"session.state","state":"paused"}));
        channel.set_paused(false);
        expect(&game, json!({"type":"session.state","state":"resumed"}));
        feed.subscribe(vec![], 250);
        expect(
            &game,
            json!({"type":"metrics.subscribe","keys":[],"interval_ms":250}),
        );
        drop(game);

        let reconnected = connect_v2(&feed);
        expect(
            &reconnected,
            json!({"type":"metrics.subscribe","keys":[],"interval_ms":250}),
        );
        expect(
            &reconnected,
            json!({"type":"session.state","state":"resumed"}),
        );

        let local = MetricsFeed::bind_local(dir.path()).unwrap();
        let game = connect_v2(&local);
        let channel = local.session_channel();
        channel.set_paused(true);
        channel.set_paused(false);
        local.subscribe(vec!["game_fps".into()], 250);
        expect(
            &game,
            json!({"type":"metrics.subscribe","keys":["game_fps"],"interval_ms":250}),
        );
        assert!(!poll_in(game.as_raw_fd(), 60));
    }

    /// Send repeated copies of a pipe writer. EOF proves every received copy was closed.
    fn send_with_fds(socket: &OwnedFd, data: &[u8], count: usize) -> OwnedFd {
        let mut pipe = [0; 2];
        assert_eq!(
            unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
            0
        );
        let (read, write) =
            unsafe { (OwnedFd::from_raw_fd(pipe[0]), OwnedFd::from_raw_fd(pipe[1])) };
        let mut iov = libc::iovec {
            iov_base: data.as_ptr().cast_mut().cast(),
            iov_len: data.len(),
        };
        let size = (count * std::mem::size_of::<RawFd>()) as u32;
        unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            let mut control = vec![
                0usize;
                (libc::CMSG_SPACE(size) as usize)
                    .div_ceil(std::mem::size_of::<usize>())
            ];
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(size) as usize;
            let header = libc::CMSG_FIRSTHDR(&msg);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(size) as usize;
            let fds = libc::CMSG_DATA(header).cast::<RawFd>();
            for i in 0..count {
                fds.add(i).write_unaligned(write.as_raw_fd());
            }
            assert_eq!(
                libc::sendmsg(socket.as_raw_fd(), &msg, libc::MSG_NOSIGNAL),
                data.len() as isize
            );
        }
        read
    }

    fn assert_fds_closed(read: &OwnedFd) {
        assert!(
            poll_in(read.as_raw_fd(), 500),
            "received descriptors still open"
        );
        let mut byte = 0u8;
        assert_eq!(
            unsafe { libc::read(read.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
            0
        );
    }

    #[tokio::test]
    async fn session_v2_output_and_packet_bounds_close_invalid_descriptors() {
        use crate::OutputMode;

        let dir = tempfile::tempdir().unwrap();
        let feed = MetricsFeed::bind_local(dir.path()).unwrap();
        let game = connect_v2(&feed);
        let channel = feed.session_channel();
        let mut pending = channel
            .begin_apply(json!({"display.fps":30}).as_object().unwrap().clone())
            .unwrap();
        assert_eq!(next(&game).unwrap()["type"], "settings.apply");
        emit(
            &game,
            json!({"type":"output","width":1920,"height":1080,"fps":30}),
        );
        for (width, fps) in [(8193, 30), (1920, 0), (1920, 361)] {
            emit(
                &game,
                json!({"type":"output","width":width,"height":1080,"fps":fps}),
            );
        }
        emit(
            &game,
            json!({"type":"settings.applied","id":1,"applied":{"display.fps":30},"values":{},"refused":{}}),
        );
        pending.applied().await.unwrap();
        pending
            .output(OutputMode {
                width: 1920,
                height: 1080,
                fps: 30,
            })
            .await
            .unwrap();

        let output = br#"{"type":"output","width":1920,"height":1080,"fps":30}"#;
        let mut oversized = output.to_vec();
        oversized.resize(8193, b' ');
        drop(game);
        for (bytes, count) in [
            (output.as_slice(), 1),
            (oversized.as_slice(), 1),
            (output.as_slice(), 70),
        ] {
            let game = connect_v2(&feed);
            let read = send_with_fds(&game, bytes, count);
            assert!(
                next(&game).is_none(),
                "invalid packet must close the connection"
            );
            assert_fds_closed(&read);
        }
    }
}
