//! The host's own relay: the shared relay inside `myhost`, outside the
//! streamed game's device view, joined to the running game through the `direct` adapter.
//! A pad joins on a fresh press made after Join with controller (`pads::JoinOnPress`,
//! `RelayInput::Join`); this session's emulators are never opened. SDL reads evdev with its
//! HIDAPI drivers off, so opening a pad writes nothing to it and no hidraw node is opened.
//! Only a DualSense that joined gets the raw lane (`host_raw`: its hidraw node and an
//! `myinputv-guard`), until it leaves.
use super::host_raw::HostRaw;
use super::pads::{JoinOnPress, Pads, SdlSource};
use super::{DirectHost, RelayTransport, apply, direct};
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// The relay's turn while a pad plays or may join, and while none can (`Pads::idle`).
const TURN: Duration = Duration::from_millis(1);
const IDLE: Duration = Duration::from_millis(8);

/// The relay's thread, which owns SDL; dropping it stops the thread.
pub struct HostRelay {
    host: DirectHost,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl HostRelay {
    /// `emulator(node)`: whether a device node is this session's emulator (None: unknown).
    /// SDL starts on the new thread; a failure there is logged and `alive` turns false.
    /// `output` and `pcm`: the game's raw output reports and controller PCM while a pad of
    /// this relay holds the raw lane. `seat_at_open` and `native`: local takeover, every pad
    /// plays at once except the pad families left native (`JoinOnPress`).
    pub fn start(
        emulator: impl Fn(&str) -> Option<bool> + Send + 'static,
        seat_at_open: bool,
        native: Vec<(u16, u16)>,
        output: tokio::sync::mpsc::Receiver<Vec<u8>>,
        pcm: tokio::sync::mpsc::Receiver<Vec<u8>>,
    ) -> Result<Self> {
        let (mut relay, host) = direct();
        // The raw lane's opens, guard pipes and cleanup run on this, off the 1 ms tick.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("mygs-host-pads-io")
            .enable_all()
            .build()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("mygs-host-pads".into())
            .spawn(move || {
                let gate = JoinOnPress {
                    emulator: Box::new(move |node| node.and_then(&emulator)),
                    seat_at_open,
                    native,
                };
                let pads = SdlSource::open_evdev()
                    .and_then(|source| Pads::join_on_press(Box::new(source), Path::new("/"), gate));
                let mut pads = match pads {
                    Ok(pads) => pads,
                    Err(error) => {
                        mygs_library::log::line(
                            "host",
                            &format!("host controllers off: {error:#}"),
                        );
                        return;
                    }
                };
                pads.allow_layouts();
                pads.allow_trackpads();
                let mut raw = HostRaw::new(output, pcm);
                // On this thread: SDL stays where it started.
                runtime.block_on(async {
                    while !stopping.load(Ordering::Acquire) {
                        let turn = match step(&mut pads, &mut relay) {
                            Ok(ask) => raw.tick(&mut pads, ask, &mut relay).await,
                            Err(error) => Err(error),
                        };
                        if let Err(error) = turn {
                            mygs_library::log::line(
                                "host",
                                &format!("host controllers failed: {error:#}"),
                            );
                            break;
                        }
                        std::thread::sleep(if pads.idle() { IDLE } else { TURN });
                    }
                    raw.stop().await;
                });
            })?;
        Ok(Self {
            host,
            stop,
            thread: Some(thread),
        })
    }
    /// A relay that runs and reads nothing until stopped.
    #[cfg(test)]
    pub fn idle() -> Self {
        let (_, host) = direct();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            host,
            stop,
            thread: Some(thread),
        }
    }
    /// A relay whose thread has already exited, as one that failed after its start.
    #[cfg(test)]
    pub fn exited() -> Self {
        let (_, host) = direct();
        let thread = std::thread::spawn(|| {});
        while !thread.is_finished() {
            std::thread::yield_now();
        }
        Self {
            host,
            stop: Arc::default(),
            thread: Some(thread),
        }
    }
    pub fn host(&self) -> &DirectHost {
        &self.host
    }
    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
    /// Stops the thread; join the handle off the async runtime.
    pub fn stop(mut self) -> Option<JoinHandle<()>> {
        self.stop.store(true, Ordering::Release);
        self.thread.take()
    }
}
impl Drop for HostRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// One turn of the relay: the host's inputs first, then one poll's events. Returns the
/// hidraw node a joining DualSense asks to have opened (`HostRaw::tick`).
pub fn step(pads: &mut Pads, relay: &mut impl RelayTransport) -> Result<Option<PathBuf>> {
    while let Some(input) = relay.recv()? {
        apply(pads, input);
    }
    let mut update = pads.poll()?;
    relay.read_at(update.reads.iter().flatten().map(|read| read.at).min());
    relay.settled(pads.settled());
    for event in update.events() {
        relay.send(event)?;
    }
    Ok(update.raw_join)
}
