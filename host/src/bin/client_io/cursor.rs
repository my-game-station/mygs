//! The receiver's side of `cursor-apart-v1`: it opens `session.cursor`, says whether it draws
//! the cursor (`draw`), and hands the host's image and state to its window. A host without the
//! capability is never asked, so it keeps the cursor in the picture.
use anyhow::{Result, ensure};
use mss_transport::cursor::{CURSOR_APART_CAPABILITY, CursorDraw, CursorEvent, MAX_CURSOR_EVENT};
use mss_transport::{CONTROL_TIMEOUT, decode_reply, quinn, read_bounded, read_json, write_json};
use mygs_host::{Action, Reply, Request, StreamGrant};
use tokio::sync::{mpsc, watch};

pub fn offered(server: &[String]) -> bool {
    server.iter().any(|c| c == CURSOR_APART_CAPABILITY)
}

/// What the window applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remote {
    Image {
        id: u64,
        size: (u16, u16),
        hot: (u16, u16),
        rgba: Vec<u8>,
    },
    /// The image shown, or `None` while the game hides the cursor.
    State {
        shown: Option<u64>,
        position: (i32, i32),
        picture: (u32, u32),
    },
    InPicture,
}

/// A checked host event for the window.
pub fn remote(event: CursorEvent) -> Result<Remote> {
    Ok(match &event {
        CursorEvent::Image {
            id,
            width,
            height,
            hot_x,
            hot_y,
            ..
        } => Remote::Image {
            id: *id,
            size: (*width, *height),
            hot: (*hot_x, *hot_y),
            rgba: event.image_rgba()?,
        },
        CursorEvent::State {
            id,
            visible,
            x,
            y,
            width,
            height,
            ..
        } => Remote::State {
            shown: visible.then_some(*id),
            position: (*x, *y),
            picture: (*width, *height),
        },
        CursorEvent::InPicture => Remote::InPicture,
    })
}

/// Open the stream and run it until the host or the window ends it.
pub async fn run(
    connection: quinn::Connection,
    credential: StreamGrant,
    draw: watch::Receiver<bool>,
    window: mpsc::Sender<Remote>,
) {
    let stream = receive(&connection, &credential, draw, &window);
    tokio::select! {
        result = stream => {
            if let Err(error) = result {
                eprintln!("MyGS cursor stream ended: {error:#}");
            }
            let _ = window.send(Remote::InPicture).await;
        }
        () = window.closed() => {}
    }
}

async fn receive(
    connection: &quinn::Connection,
    credential: &StreamGrant,
    mut draw: watch::Receiver<bool>,
    window: &mpsc::Sender<Remote>,
) -> Result<()> {
    let (mut send, mut recv) = tokio::time::timeout(CONTROL_TIMEOUT, async {
        let (mut send, mut recv) = connection.open_bi().await?;
        let request = Request {
            version: 1,
            credential: credential.clone(),
            action: Action::SessionCursor {},
        };
        write_json(&mut send, &request).await?;
        let reply: Reply = decode_reply(read_json(&mut recv).await?)?;
        ensure!(reply.ok, "host refused the cursor stream");
        Ok::<_, anyhow::Error>((send, recv))
    })
    .await??;
    // The reader owns partial frames; choices go out from this task.
    let reader = async move {
        while let Some(event) = read_bounded::<CursorEvent>(&mut recv, MAX_CURSOR_EVENT).await? {
            if window.send(remote(event)?).await.is_err() {
                break;
            }
        }
        anyhow::Ok(())
    };
    let writer = async move {
        loop {
            let value = *draw.borrow_and_update();
            write_json(&mut send, &CursorDraw { draw: value }).await?;
            if draw.changed().await.is_err() {
                let _ = send.finish();
                return anyhow::Ok(());
            }
        }
    };
    tokio::select! {
        result = reader => result,
        result = writer => result,
    }
}

#[derive(Default)]
pub struct Display {
    system: mss_window::RemoteCursor,
    image: Option<Image>,
    point: Option<Point>,
    separate: bool,
    requested: bool,
    /// A change not yet presented, and when the cursor alone last presented.
    dirty: bool,
    drawn: Option<std::time::Instant>,
}

struct Point {
    id: u64,
    position: (i32, i32),
    picture: (u32, u32),
}

struct Image {
    id: u64,
    size: (u16, u16),
    hot: (u16, u16),
    rgba: Vec<u8>,
}

impl Display {
    pub fn update(&mut self, event: Remote, lead: bool) -> Result<()> {
        self.dirty = true;
        match event {
            Remote::Image {
                id,
                size,
                hot,
                rgba,
            } => {
                if lead {
                    self.system.set_image(id, size, hot, &rgba)?;
                }
                self.image = Some(Image {
                    id,
                    size,
                    hot,
                    rgba,
                });
            }
            Remote::State {
                shown,
                position,
                picture,
            } => {
                self.point = shown.map(|id| Point {
                    id,
                    position,
                    picture,
                });
                self.separate = true;
                if lead {
                    self.system.set_shown(shown);
                    self.system.set_drawing(self.requested);
                }
            }
            Remote::InPicture => {
                self.point = None;
                self.separate = false;
                if lead {
                    self.system.set_drawing(false);
                }
            }
        }
        Ok(())
    }

    pub fn frame(&self) -> Option<mss_window::CursorFrame<'_>> {
        let &Point {
            id,
            position,
            picture,
        } = self.point.as_ref()?;
        let Image {
            size, hot, rgba, ..
        } = self.image.as_ref().filter(|image| image.id == id)?;
        Some(mss_window::CursorFrame {
            id,
            size: *size,
            hot: *hot,
            rgba,
            position,
            picture,
        })
    }

    /// Whether to present the cursor alone now: at most once per `interval`, so a fast
    /// mouse never queues a present per move. A video frame shows it in between.
    pub fn take_redraw(&mut self, now: std::time::Instant, interval: std::time::Duration) -> bool {
        let due = self.dirty
            && self
                .drawn
                .is_none_or(|drawn| now.saturating_duration_since(drawn) >= interval);
        if due {
            self.dirty = false;
            self.drawn = Some(now);
        }
        due
    }

    pub fn request_drawing(&mut self, draw: bool) {
        if self.requested != draw {
            self.requested = draw;
            self.system.set_drawing(self.separate && draw);
        }
    }

    pub fn promoted(&mut self) -> Result<()> {
        if let Some(image) = &self.image {
            self.system
                .set_image(image.id, image.size, image.hot, &image.rgba)?;
        }
        self.system
            .set_shown(self.point.as_ref().map(|point| point.id));
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::cursor::hex;

    #[test]
    fn only_a_host_listing_the_capability_is_asked() {
        assert!(!offered(&["session-live-v1".into()]));
        assert!(offered(&[CURSOR_APART_CAPABILITY.into()]));
    }

    #[test]
    fn cursor_moves_present_at_most_once_per_interval() {
        let (start, interval) = (
            std::time::Instant::now(),
            std::time::Duration::from_millis(16),
        );
        let mut display = Display::default();
        assert!(!display.take_redraw(start, interval));
        let moved = || Remote::State {
            shown: None,
            position: (1, 1),
            picture: (8, 8),
        };
        display.update(moved(), false).unwrap();
        assert!(display.take_redraw(start, interval));
        display.update(moved(), false).unwrap();
        display.update(moved(), false).unwrap();
        assert!(!display.take_redraw(start + std::time::Duration::from_millis(5), interval));
        assert!(display.take_redraw(start + interval, interval));
        assert!(!display.take_redraw(start + interval * 3, interval));
    }

    #[test]
    fn events_become_window_changes() {
        let image = CursorEvent::Image {
            id: 3,
            width: 1,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: hex(&[1, 2, 3, 4]),
        };
        assert_eq!(
            remote(image).unwrap(),
            Remote::Image {
                id: 3,
                size: (1, 1),
                hot: (0, 0),
                rgba: vec![1, 2, 3, 4]
            }
        );
        let state = |visible| CursorEvent::State {
            id: if visible { 3 } else { 0 },
            visible,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            t_ns: 0,
        };
        for (visible, shown) in [(true, Some(3)), (false, None)] {
            assert_eq!(
                remote(state(visible)).unwrap(),
                Remote::State {
                    shown,
                    position: (0, 0),
                    picture: (1, 1),
                }
            );
        }
        assert_eq!(remote(CursorEvent::InPicture).unwrap(), Remote::InPicture);
        let broken = CursorEvent::Image {
            id: 3,
            width: 2,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: hex(&[1, 2, 3, 4]),
        };
        assert!(remote(broken).is_err());
    }
}
