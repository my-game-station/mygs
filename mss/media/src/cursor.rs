//! The cursor apart from the picture (Streamscope `mygs/cursor`). The compositor gets one end
//! of a `SOCK_SEQPACKET` pair as `MYGS_CURSOR_FD` and, while the root property
//! `MYGS_CURSOR_APART` is 1, leaves the cursor out of the picture and writes one record per
//! change: the image when it changes, the hotspot position when it moves. A compositor
//! without the feature never writes and keeps the cursor in the picture.
use anyhow::{Result, bail, ensure};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use tokio::io::unix::AsyncFd;
use tokio::sync::watch;

/// Larger cursors stay in the picture (Streamscope `k_nMaxSide`; `mss_transport::cursor` has
/// its own copy, as neither crate depends on the other).
pub const MAX_CURSOR_SIDE: u16 = 128;
const MAGIC: u32 = 0x4353_474D; // "MGSC" little-endian
const HEADER: usize = 8;
const IMAGE_HEADER: usize = HEADER + 16;
const MAX_RECORD: usize = IMAGE_HEADER + MAX_CURSOR_SIDE as usize * MAX_CURSOR_SIDE as usize * 4;

/// A cursor image, straight-alpha RGBA rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorImage {
    pub id: u64,
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub rgba: Vec<u8>,
}

/// Where the cursor is: its hotspot in pixels of a `width` x `height` picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CursorState {
    /// The image shown; 0 when hidden.
    pub id: u64,
    pub visible: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// CLOCK_MONOTONIC when the compositor read it.
    pub t_ns: u64,
}

/// The latest image and state. Readers see only the newest, so moves coalesce.
#[derive(Debug, Clone, Default)]
pub struct CursorSnapshot {
    pub image: Option<Arc<CursorImage>>,
    pub state: CursorState,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CursorRecord {
    Image(CursorImage),
    State(CursorState),
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// One Streamscope record (layout in Streamscope `src/mygs_cursor.cpp`).
pub fn parse_record(bytes: &[u8]) -> Result<CursorRecord> {
    ensure!(bytes.len() >= HEADER, "short cursor record");
    ensure!(u32_at(bytes, 0) == MAGIC, "not a cursor record");
    ensure!(bytes[5] == 1, "unknown cursor record version");
    match bytes[4] {
        1 => {
            ensure!(bytes.len() >= IMAGE_HEADER, "short cursor image");
            let (width, height) = (u16_at(bytes, 16), u16_at(bytes, 18));
            let (hot_x, hot_y) = (u16_at(bytes, 20), u16_at(bytes, 22));
            ensure!(
                (1..=MAX_CURSOR_SIDE).contains(&width) && (1..=MAX_CURSOR_SIDE).contains(&height),
                "cursor image size out of range"
            );
            ensure!(
                hot_x < width && hot_y < height,
                "cursor hotspot outside its image"
            );
            let pixels = &bytes[IMAGE_HEADER..];
            ensure!(
                pixels.len() == width as usize * height as usize * 4,
                "cursor image length mismatch"
            );
            // Premultiplied ARGB32 little-endian (B, G, R, A) to straight RGBA.
            let mut rgba = Vec::with_capacity(pixels.len());
            for px in pixels.as_chunks::<4>().0 {
                let a = px[3];
                let straight = |c: u8| match a {
                    0 => 0,
                    255 => c,
                    _ => ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8,
                };
                rgba.extend_from_slice(&[straight(px[2]), straight(px[1]), straight(px[0]), a]);
            }
            Ok(CursorRecord::Image(CursorImage {
                id: u64_at(bytes, 8),
                width,
                height,
                hot_x,
                hot_y,
                rgba,
            }))
        }
        2 => {
            ensure!(bytes.len() == HEADER + 36, "cursor state length mismatch");
            let state = CursorState {
                id: u64_at(bytes, 8),
                visible: bytes[16] != 0,
                x: u32_at(bytes, 20) as i32,
                y: u32_at(bytes, 24) as i32,
                width: u32_at(bytes, 28),
                height: u32_at(bytes, 32),
                t_ns: u64_at(bytes, 36),
            };
            ensure!(
                state.width <= 16384 && state.height <= 16384,
                "cursor picture size out of range"
            );
            Ok(CursorRecord::State(state))
        }
        kind => bail!("unknown cursor record kind {kind}"),
    }
}

/// Apply one record to the snapshot. A state naming an image never received shows nothing.
pub fn apply_record(snapshot: &mut CursorSnapshot, record: CursorRecord) {
    match record {
        CursorRecord::Image(image) => snapshot.image = Some(Arc::new(image)),
        CursorRecord::State(mut state) => {
            if state.visible && snapshot.image.as_ref().map(|i| i.id) != Some(state.id) {
                state.visible = false;
            }
            if !state.visible {
                state.id = 0;
            }
            snapshot.state = state;
        }
    }
}

/// The compositor's end (inherited as `MYGS_CURSOR_FD`) and the host's end.
pub fn cursor_socket_pair() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: socketpair writes two new descriptors into `fds` on success.
    let rc = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    };
    ensure!(
        rc == 0,
        "cursor socket: {}",
        std::io::Error::last_os_error()
    );
    // SAFETY: both descriptors are new and owned here.
    let (compositor, host) =
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // SAFETY: valid descriptor; AsyncFd needs it non-blocking.
    let set = unsafe {
        let flags = libc::fcntl(host.as_raw_fd(), libc::F_GETFL);
        flags != -1 && libc::fcntl(host.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) != -1
    };
    ensure!(
        set,
        "cursor socket non-blocking: {}",
        std::io::Error::last_os_error()
    );
    Ok((compositor, host))
}

/// The compositor's cursor, read by a task that ends with the compositor.
pub struct CursorFeed {
    snapshots: watch::Receiver<CursorSnapshot>,
    task: tokio::task::JoinHandle<()>,
}

impl CursorFeed {
    /// Read records from the host's end of [`cursor_socket_pair`].
    pub fn spawn(host_end: OwnedFd) -> Result<Self> {
        // SAFETY: the OwnedFd stays open and unchanged while the AsyncFd owns it.
        let socket =
            unsafe { AsyncFd::register_with_interest(host_end, tokio::io::Interest::READABLE) }
                .map_err(|error| anyhow::anyhow!("watch cursor socket: {error}"))?;
        let (tx, snapshots) = watch::channel(CursorSnapshot::default());
        let task = tokio::spawn(async move {
            if let Err(error) = read_records(socket, tx).await {
                mygs_library::log::line("video", &format!("cursor feed ended: {error:#}"));
            }
        });
        Ok(Self { snapshots, task })
    }

    pub fn subscribe(&self) -> watch::Receiver<CursorSnapshot> {
        self.snapshots.clone()
    }
}

impl Drop for CursorFeed {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_records(socket: AsyncFd<OwnedFd>, tx: watch::Sender<CursorSnapshot>) -> Result<()> {
    let mut buffer = vec![0u8; MAX_RECORD];
    loop {
        let mut guard = socket.readable().await?;
        let read = guard.try_io(|fd| {
            // SAFETY: the buffer is valid for its length; MSG_TRUNC returns the real length.
            let n = unsafe {
                libc::recv(
                    fd.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    libc::MSG_TRUNC | libc::MSG_DONTWAIT,
                )
            };
            if n < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(n as usize)
            }
        });
        let n = match read {
            Ok(result) => result?,
            Err(_would_block) => continue,
        };
        if n == 0 {
            return Ok(()); // the compositor closed its end
        }
        if n > buffer.len() {
            mygs_library::log::line("video", "cursor record too large, dropped");
            continue;
        }
        match parse_record(&buffer[..n]) {
            Ok(record) => tx.send_modify(|snapshot| apply_record(snapshot, record)),
            Err(error) => {
                mygs_library::log::line("video", &format!("cursor record refused: {error:#}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(kind: u8) -> Vec<u8> {
        let mut b = MAGIC.to_le_bytes().to_vec();
        b.extend([kind, 1, 0, 0]);
        b
    }
    fn image_record(id: u64, w: u16, h: u16, hot: (u16, u16), argb: u32) -> Vec<u8> {
        let mut b = header(1);
        b.extend(id.to_le_bytes());
        for v in [w, h, hot.0, hot.1] {
            b.extend(v.to_le_bytes());
        }
        for _ in 0..w as usize * h as usize {
            b.extend(argb.to_le_bytes());
        }
        b
    }
    fn state_record(id: u64, visible: bool, x: i32, y: i32) -> Vec<u8> {
        let mut b = header(2);
        b.extend(id.to_le_bytes());
        b.extend([visible as u8, 0, 0, 0]);
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        b.extend(1920u32.to_le_bytes());
        b.extend(1080u32.to_le_bytes());
        b.extend(42u64.to_le_bytes());
        b
    }

    #[test]
    fn an_image_record_becomes_straight_rgba() {
        // Half-transparent premultiplied red: A=0x80, R=0x40.
        let record = parse_record(&image_record(7, 2, 1, (1, 0), 0x8040_0000)).unwrap();
        let CursorRecord::Image(image) = record else {
            panic!("not an image")
        };
        assert_eq!(
            (image.id, image.width, image.height, image.hot_x),
            (7, 2, 1, 1)
        );
        assert_eq!(&image.rgba[..4], &[0x80, 0, 0, 0x80]);
        assert_eq!(image.rgba.len(), 8);
    }

    #[test]
    fn a_state_record_is_read() {
        let CursorRecord::State(state) = parse_record(&state_record(7, true, -3, 500)).unwrap()
        else {
            panic!("not a state")
        };
        assert_eq!(
            state,
            CursorState {
                id: 7,
                visible: true,
                x: -3,
                y: 500,
                width: 1920,
                height: 1080,
                t_ns: 42
            }
        );
    }

    #[test]
    fn malformed_records_are_refused() {
        let mut bad_magic = state_record(1, true, 0, 0);
        bad_magic[0] ^= 1;
        assert!(parse_record(&bad_magic).is_err());
        assert!(parse_record(&image_record(1, 129, 1, (0, 0), 0)).is_err());
        assert!(parse_record(&image_record(1, 2, 2, (2, 0), 0)).is_err());
        let mut short = image_record(1, 2, 2, (0, 0), 0);
        short.pop();
        assert!(parse_record(&short).is_err());
        assert!(parse_record(&state_record(1, true, 0, 0)[..20]).is_err());
    }

    #[test]
    fn a_state_without_its_image_shows_nothing() {
        let mut snapshot = CursorSnapshot::default();
        apply_record(
            &mut snapshot,
            parse_record(&state_record(9, true, 1, 1)).unwrap(),
        );
        assert!(!snapshot.state.visible);
        apply_record(
            &mut snapshot,
            parse_record(&image_record(9, 1, 1, (0, 0), 0xff00_0000)).unwrap(),
        );
        apply_record(
            &mut snapshot,
            parse_record(&state_record(9, true, 1, 1)).unwrap(),
        );
        assert!(snapshot.state.visible);
        apply_record(
            &mut snapshot,
            parse_record(&state_record(0, false, 0, 0)).unwrap(),
        );
        assert_eq!((snapshot.state.visible, snapshot.state.id), (false, 0));
    }

    #[tokio::test]
    async fn the_feed_keeps_only_the_newest_position() {
        let (compositor, host) = cursor_socket_pair().unwrap();
        let feed = CursorFeed::spawn(host).unwrap();
        let mut rx = feed.subscribe();
        let send = |bytes: &[u8]| {
            // SAFETY: valid socket and buffer.
            let n = unsafe {
                libc::send(
                    compositor.as_raw_fd(),
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    0,
                )
            };
            assert_eq!(n, bytes.len() as isize);
        };
        send(&image_record(3, 4, 4, (0, 0), 0xff00_ff00));
        for x in 0..50 {
            send(&state_record(3, true, x, 0));
        }
        drop(compositor);
        // The reader ends at EOF; a slow reader sees only the newest state.
        while rx.changed().await.is_ok() {}
        let snapshot = rx.borrow().clone();
        assert_eq!((snapshot.state.x, snapshot.state.visible), (49, true));
        assert_eq!(snapshot.image.unwrap().rgba[..4], [0, 0xff, 0, 0xff]);
    }
}
