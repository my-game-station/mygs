//! Local takeover: a Steam game MyGS installs, played on this host's own
//! screen, gets the host's own pads as virtual pads of each player's own family, and its
//! device view hides the physical ones, as a streamed game's does.
//!
//! The worker holds the view's socket (`take_over`), and the guard wraps the game with
//! `myguardian --device-view-or-native`. The relay starts only once the view said `ready`, so
//! a game that went native (no socket, a failed setup) never gets emulators. A view or relay
//! that fails before `start` drops the emulators, then closes the view, and the guardian runs
//! the game without it. The host's pads are seated before `start`, so the game sees them at
//! its start. A relay that stops after `start` is restarted a few times; after that the game
//! gets the physical pads back in its view. Pads of a native family (`shipped_native_pads`)
//! are never relayed and are shown to the game as they are.
use super::*;
use crate::controller_relay::DirectHost;
use crate::controller_relay::host::HostRelay;
use crate::stream_controller_devices::{Grant, READY_TIMEOUT, SessionDevices, ViewListener};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The longest `start` waits for the host's pads to be seated; it starts as soon as the relay
/// has announced every pad present and they are seated.
const SEAT_WAIT: Duration = Duration::from_secs(2);
/// Restarts of a relay that stopped mid-game, before the physical pads come back.
const RELAY_TRIES: u8 = 3;
/// A relay that ran this long without stopping starts its count of tries again.
const STABLE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Waiting,
    /// The view covers `/dev` and waits for `start`: the relay may make emulators.
    Ready,
    Started,
    Failed,
}

/// Starts the host's relay (`HostRelay::start`; a fake in tests).
pub(super) type StartRelay =
    Box<dyn Fn(SessionDevices, Vec<(u16, u16)>) -> Result<(HostRelay, DirectOutput)> + Send>;
fn start_relay() -> StartRelay {
    Box::new(|devices, native| {
        let (output, receivers) = DirectOutput::bounded();
        let relay = HostRelay::start(
            move |node| devices.owns(Path::new("/"), node),
            true,
            native,
            receivers.raw,
            receivers.pcm,
        )?;
        Ok((relay, output))
    })
}

pub(super) struct Takeover {
    socket: PathBuf,
    phase: tokio::sync::watch::Receiver<Phase>,
    /// The host's relay, once the view is ready; its raw output lane stays open beside it
    /// (pads seated at open play typed).
    relay: Option<(HostRelay, DirectOutput)>,
    start_relay: StartRelay,
    /// Restarts after the relay stopped mid-game, and when the next may run.
    tries: u8,
    next_try: Option<Instant>,
    /// When the running relay started.
    running_since: Option<Instant>,
    /// Every relay restart failed: the physical pads are back in the game's view.
    released: bool,
    native: Vec<(u16, u16)>,
    /// Physical pads shown to the game (native families, or all once released), by device.
    shown: BTreeMap<PathBuf, Grant>,
    shown_at: Option<Instant>,
    /// Host arrivals planned and not yet seated.
    building: usize,
    seated: Arc<tokio::sync::Notify>,
    view: JoinHandle<()>,
}
impl Drop for Takeover {
    fn drop(&mut self) {
        // The view's connection closes with its task: a guardian still waiting plays native.
        self.view.abort();
    }
}
impl Takeover {
    pub(super) fn relay(&self) -> Option<&DirectHost> {
        self.relay.as_ref().map(|(relay, _)| relay.host())
    }
}

impl LocalPads {
    /// Local takeover: binds the game's device view socket in `runtime` for `guardian` and
    /// returns it; the game's command is wrapped with it. The host's pads become this game's
    /// players from seat 0 (after any native family's pads), so the seat file's offset is the
    /// count of physical pads the game sees.
    // shortcut: a game that went native closes its allow list for good (`native_again`), so a
    // later take-over of the same instance fails to native; reopening it safely needs proof that
    // the old view task and any in-flight attach are gone. Reopen it then, if a retry is wanted.
    pub fn take_over(&mut self, runtime: &Path, guardian: PathBuf) -> Result<PathBuf> {
        let view = ViewListener::bind(runtime, guardian)?;
        let socket = view.path().to_owned();
        let devices = self.controller.devices();
        let (phase, watch) = tokio::sync::watch::channel(Phase::Waiting);
        let seated = Arc::new(tokio::sync::Notify::new());
        let seats = seated.clone();
        let view = tokio::spawn(async move {
            let ready = match view.ready(READY_TIMEOUT).await {
                Ok(ready) => ready,
                Err(error) => return failed(&phase, &error),
            };
            let _ = phase.send(Phase::Ready);
            let _ = tokio::time::timeout(SEAT_WAIT, seats.notified()).await;
            match ready.start_or_keep(&devices).await {
                Ok(_) => {
                    let _ = phase.send(Phase::Started);
                }
                Err((error, channel)) => {
                    failed(&phase, &error);
                    // Held until `native_again` dropped the emulators and aborts this task: the
                    // guardian hears the view closed only then.
                    let _channel = channel;
                    std::future::pending::<()>().await;
                }
            }
        });
        (self.host_pads, self.counted) = (0, None);
        self.controller
            .set_max_controllers(LEGACY_CONTROLLER_SLOTS as u8);
        self.takeover = Some(Takeover {
            socket: socket.clone(),
            phase: watch,
            relay: None,
            start_relay: start_relay(),
            tries: 0,
            next_try: None,
            running_since: None,
            released: false,
            native: shipped_native_pads(),
            shown: BTreeMap::new(),
            shown_at: None,
            building: 0,
            seated,
            view,
        });
        Ok(socket)
    }
    /// The device view socket while the game is taken over.
    pub fn view_socket(&self) -> Option<&Path> {
        self.takeover.as_ref().map(|t| t.socket.as_path())
    }
    /// The allow list of this game's emulators: a device that takes the game over makes its
    /// emulators in it, so the game's device view shows them too.
    pub fn devices(&self) -> SessionDevices {
        self.controller.devices()
    }
    /// The host's own seats in the seat file (slot, phys, kind), for a device's take-over of
    /// this game, whose session writes the file: none unless taken over.
    pub fn host_seat_entries(&self) -> Vec<(u8, String, EmulatorKind)> {
        if self.takeover.is_none() {
            return vec![];
        }
        self.controller
            .seat_entries(0)
            .into_iter()
            .filter(|(n, ..)| self.controller.holder(*n) == Some(Holder::Host))
            .map(|(n, phys, kind)| (n + self.host_pads, phys, kind))
            .collect()
    }
    /// Every millisecond: starts the relay once the view is ready, takes the relay's events
    /// (arrivals come back to `build` off the lock, then `seat_host_pads`), restarts a relay
    /// that stopped, and ends the takeover when the view failed.
    pub fn host_pad_events(&mut self) -> Vec<HostArrivals> {
        let now = Instant::now();
        let Some(takeover) = self.takeover.as_mut() else {
            return vec![];
        };
        let phase = *takeover.phase.borrow();
        match phase {
            Phase::Failed => {
                self.native_again();
                return vec![];
            }
            Phase::Waiting => return vec![],
            Phase::Ready | Phase::Started => {}
        }
        self.show_native_pads(now, false);
        let Some(takeover) = self.takeover.as_mut() else {
            return vec![];
        };
        if takeover.released {
            return vec![];
        }
        let alive = match &takeover.relay {
            Some((relay, _)) => relay.alive(),
            None => {
                if takeover.next_try.is_some_and(|at| now < at) {
                    return vec![];
                }
                let attempt = takeover.tries + 1;
                match (takeover.start_relay)(self.controller.devices(), takeover.native.clone()) {
                    Ok(relay) => {
                        let alive = relay.0.alive();
                        takeover.relay = Some(relay);
                        takeover.running_since = Some(now);
                        mygs_library::log::line(
                            "host",
                            &format!(
                                "local takeover: the host's controllers play through MyInput (start {attempt})"
                            ),
                        );
                        alive
                    }
                    Err(error) => {
                        self.relay_lost(now, &format!("did not start: {error:#}"));
                        return vec![];
                    }
                }
            }
        };
        if !alive {
            self.relay_lost(now, "stopped");
            return vec![];
        }
        let Some(takeover) = self.takeover.as_mut() else {
            return vec![];
        };
        let Some(relay) = takeover.relay().cloned() else {
            return vec![];
        };
        if takeover
            .running_since
            .is_some_and(|since| now.duration_since(since) >= STABLE)
        {
            (takeover.tries, takeover.running_since) = (0, None);
        }
        let (planned, changed, _) =
            host_pads::events(&mut self.controller, &self.instance_id, &relay);
        takeover.building += planned.len();
        // Every pad present is announced and seated: the waiting view may start the game.
        if relay.settled() && takeover.building == 0 {
            takeover.seated.notify_one();
        }
        if changed {
            self.sync_output();
        }
        planned
    }
    /// Seats what was built; the relay hears which pads play.
    pub fn seat_host_pads(&mut self, built: BuiltHostArrivals) {
        let seated = self.seat_pads(built.built);
        let seated = seated.unwrap_or_else(|error| {
            mygs_library::log::line("host", &format!("local takeover refused: {error:#}"));
            vec![]
        });
        if let Some(takeover) = &mut self.takeover {
            takeover.building = takeover.building.saturating_sub(1);
            if let Some(relay) = takeover.relay() {
                host_pads::reply(relay, built.arrivals, &seated);
            }
        }
    }
    /// The relay stopped or did not start. Before `start` the game goes native. After it the
    /// relay is restarted with a growing wait, `RELAY_TRIES` times; then the physical pads go
    /// back into the game's view, so the game is never left without pads or with doubles.
    fn relay_lost(&mut self, now: Instant, why: &str) {
        let Some(takeover) = self.takeover.as_mut() else {
            return;
        };
        takeover.relay = None;
        let started = *takeover.phase.borrow() == Phase::Started;
        takeover.tries += 1;
        let tries = takeover.tries;
        mygs_library::log::line(
            "host",
            &format!("local takeover: host controllers {why} (try {tries} of {RELAY_TRIES})"),
        );
        let _ = self.controller.leave(&Holder::Host);
        self.sync_output();
        if !started {
            self.native_again();
            return;
        }
        let Some(takeover) = self.takeover.as_mut() else {
            return;
        };
        if tries < RELAY_TRIES {
            takeover.next_try = Some(now + Duration::from_millis(250 << tries));
            return;
        }
        takeover.released = true;
        mygs_library::log::line(
            "host",
            "local takeover: the game gets the host's physical controllers back",
        );
        self.show_native_pads(now, true);
    }
    /// Every `RECOUNT` (or now): the physical pads the game sees natively are granted in its
    /// view (a native family's, or all once released), and they are its first players.
    fn show_native_pads(&mut self, now: Instant, force: bool) {
        let devices = self.controller.devices();
        let Some(takeover) = self.takeover.as_mut() else {
            return;
        };
        if !force
            && takeover
                .shown_at
                .is_some_and(|at| now.duration_since(at) < RECOUNT)
        {
            return;
        }
        takeover.shown_at = Some(now);
        let wanted: Vec<PathBuf> =
            crate::stream_controller_devices::physical_pads(&self.roots.input, &self.roots.udev)
                .into_iter()
                .filter(|pad| {
                    takeover.released || takeover.native.contains(&(pad.vendor, pad.product))
                })
                .map(|pad| pad.device)
                .collect();
        takeover.shown.retain(|device, _| wanted.contains(device));
        for device in wanted {
            if takeover.shown.contains_key(&device) {
                continue;
            }
            match devices.authorize(device.clone()) {
                Ok(grant) => {
                    takeover.shown.insert(device, grant);
                }
                Err(error) => mygs_library::log::line(
                    "host",
                    &format!("local takeover: a native controller is not shown: {error:#}"),
                ),
            }
        }
        let shown = (takeover.shown.len() as u8).min(LEGACY_CONTROLLER_SLOTS as u8);
        if shown != self.host_pads {
            // The pads the game sees natively take seats too: the total stays within the cap.
            self.host_pads = shown;
            self.controller.set_max_controllers(
                LEGACY_CONTROLLER_SLOTS.saturating_sub(shown.into()).max(1) as u8,
            );
        }
    }
    /// The game went native: its emulators go at once, then the view closes, and the host's
    /// own pads are its fixed first players again.
    fn native_again(&mut self) {
        let _ = self.controller.leave(&Holder::Host);
        self.sync_output();
        // A view that attaches after this (its `start` already under way) is refused, and one
        // that attached is let go: the guardian plays native, or shows the physical pads.
        self.controller.devices().close();
        self.takeover = None;
        self.host_pads = count_host_pads(&self.roots);
        self.counted = Some(Instant::now());
        self.controller.set_max_controllers(
            LEGACY_CONTROLLER_SLOTS
                .saturating_sub(self.host_pads.into())
                .max(1) as u8,
        );
    }
}

fn failed(phase: &tokio::sync::watch::Sender<Phase>, error: &anyhow::Error) {
    mygs_library::log::line(
        "host",
        &format!("local takeover: no device view, the game plays native: {error:#}"),
    );
    let _ = phase.send(Phase::Failed);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Pad;
    impl slots::Emulator for Pad {
        fn kind(&self) -> EmulatorKind {
            EmulatorKind::Xbox
        }
        fn apply(&mut self, _: &ControllerState) -> Result<()> {
            Ok(())
        }
        fn release(&mut self) -> Result<()> {
            Ok(())
        }
        fn feedback(&mut self) -> Result<Vec<Feedback>> {
            Ok(vec![])
        }
    }

    /// The guardian connects and its view fails before `ready`: the takeover ends at once,
    /// with no relay and no emulators, the socket is gone, and the host's own pads play
    /// native again. The guardian then runs the game without its view
    /// (`tests/local_device_view.rs`).
    #[tokio::test]
    async fn a_view_that_never_starts_ends_the_takeover_without_emulators() -> Result<()> {
        let runtime = tempfile::tempdir()?;
        let guardian = runtime.path().join("myguardian");
        std::fs::write(&guardian, "")?;
        let mut pads = LocalPads::with_controllers("i1", 1, Arc::new(|_, _| Ok(Box::new(Pad))));
        let socket = pads.take_over(runtime.path(), guardian)?;
        assert_eq!(pads.view_socket(), Some(socket.as_path()));
        assert!(
            pads.players().is_empty(),
            "no fixed host seats under takeover"
        );
        assert!(
            pads.host_pad_events().is_empty(),
            "no relay before the view is ready"
        );
        let mut helper = tokio::net::UnixStream::connect(&socket).await?;
        use tokio::io::AsyncWriteExt;
        helper.write_all(b"error cover /dev: refused\n").await?;
        let began = Instant::now();
        while pads.view_socket().is_some() {
            assert!(began.elapsed() < Duration::from_secs(5), "never torn down");
            pads.host_pad_events();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(pads.controller.players().is_empty(), "no emulators");
        assert!(!socket.exists());
        Ok(())
    }

    /// A taken-over game whose view already started (or not), with a relay that has always
    /// already exited, counting its starts.
    async fn dead_relay(
        started: bool,
    ) -> Result<(
        LocalPads,
        tempfile::TempDir,
        Arc<std::sync::atomic::AtomicU8>,
        tokio::sync::watch::Sender<Phase>,
    )> {
        let runtime = tempfile::tempdir()?;
        let guardian = runtime.path().join("myguardian");
        std::fs::write(&guardian, "")?;
        let mut pads = LocalPads::with_controllers("i1", 0, Arc::new(|_, _| Ok(Box::new(Pad))));
        pads.take_over(runtime.path(), guardian)?;
        let starts = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let counted = starts.clone();
        let (phase, watch) = tokio::sync::watch::channel(if started {
            Phase::Started
        } else {
            Phase::Ready
        });
        let takeover = pads.takeover.as_mut().unwrap();
        takeover.phase = watch;
        takeover.start_relay = Box::new(move |_, _| {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok((HostRelay::exited(), DirectOutput::bounded().0))
        });
        Ok((pads, runtime, starts, phase))
    }

    /// Before `start`, a relay that stopped sends the game native: no takeover, no emulators.
    #[tokio::test]
    async fn a_relay_dead_before_start_sends_the_game_native() -> Result<()> {
        let (mut pads, _runtime, starts, _phase) = dead_relay(false).await?;
        pads.host_pad_events();
        assert_eq!(starts.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(pads.view_socket().is_none(), "the guardian falls back");
        // A view whose `start` was under way is refused: it never starts in the view.
        struct Line;
        impl crate::stream_controller_devices::Channel for Line {
            fn call(&mut self, _: &str) -> Result<()> {
                Ok(())
            }
        }
        assert!(pads.devices().attach_or_return(Box::new(Line)).is_err());
        Ok(())
    }

    /// A relay that ran a stable stretch starts its count of tries again, so stops far
    /// apart in a long session never release the pads.
    #[tokio::test]
    async fn a_stable_relay_starts_its_tries_again() -> Result<()> {
        let (mut pads, _runtime, _starts, _phase) = dead_relay(true).await?;
        let takeover = pads.takeover.as_mut().unwrap();
        takeover.relay = Some((HostRelay::idle(), DirectOutput::bounded().0));
        takeover.tries = RELAY_TRIES - 1;
        takeover.running_since = Some(Instant::now() - STABLE);
        pads.host_pad_events();
        assert_eq!(pads.takeover.as_ref().unwrap().tries, 0);
        Ok(())
    }

    /// After `start`, a relay that stopped is restarted `RELAY_TRIES` times, then the game
    /// gets the physical pads back in its view, as its first players.
    #[tokio::test]
    async fn a_relay_dead_mid_game_restarts_then_shows_the_physical_pads() -> Result<()> {
        let (mut pads, _runtime, starts, _phase) = dead_relay(true).await?;
        let root = tempfile::tempdir()?;
        pads.roots = fake_sysfs(root.path(), &[(3, 0x045e, 0x0b13)])?;
        for _ in 0..10 {
            pads.host_pad_events();
            if let Some(takeover) = pads.takeover.as_mut() {
                takeover.next_try = None; // no backoff in the test
            }
        }
        assert_eq!(
            starts.load(std::sync::atomic::Ordering::Relaxed),
            RELAY_TRIES,
            "capped"
        );
        assert!(pads.view_socket().is_some(), "the game keeps its view");
        let shown = pads.devices().granted();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].ends_with("hid3"));
        assert_eq!(pads.host_pads, 1, "seat file offset");
        Ok(())
    }

    /// A native family's pad is never relayed: it is shown to the game as it is.
    #[tokio::test]
    async fn a_native_family_pad_is_shown_to_the_game() -> Result<()> {
        let (mut pads, _runtime, _starts, _phase) = dead_relay(true).await?;
        let root = tempfile::tempdir()?;
        pads.roots = fake_sysfs(root.path(), &[(3, 0x045e, 0x0b13), (4, 0x054c, 0x0ce6)])?;
        let takeover = pads.takeover.as_mut().unwrap();
        takeover.native = vec![(0x054c, 0x0ce6)];
        takeover.next_try = Some(Instant::now() + Duration::from_secs(60)); // keep it alive
        takeover.tries = 1;
        pads.show_native_pads(Instant::now(), true);
        let shown = pads.devices().granted();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].ends_with("hid4"), "{shown:?}");
        assert_eq!(pads.host_pads, 1);
        Ok(())
    }

    /// `/sys/class/input` and udev's database with physical pads (event number, vendor,
    /// product), each under its own HID device `hidN`.
    fn fake_sysfs(root: &Path, pads: &[(u32, u16, u16)]) -> Result<PadRoots> {
        let (input, udev) = (root.join("class/input"), root.join("udev"));
        std::fs::create_dir_all(&input)?;
        std::fs::create_dir_all(&udev)?;
        for &(n, vendor, product) in pads {
            let device = root.join(format!("devices/pci0000:00/usb1/hid{n}"));
            let node = device.join(format!("input/input{n}/event{n}"));
            std::fs::create_dir_all(&node)?;
            std::fs::create_dir_all(node.parent().unwrap().join("id"))?;
            std::fs::write(
                node.parent().unwrap().join("id/vendor"),
                format!("{vendor:04x}\n"),
            )?;
            std::fs::write(
                node.parent().unwrap().join("id/product"),
                format!("{product:04x}\n"),
            )?;
            std::fs::write(node.join("dev"), format!("13:{}\n", 64 + n))?;
            std::os::unix::fs::symlink(&node, input.join(format!("event{n}")))?;
            std::fs::write(
                udev.join(format!("c13:{}", 64 + n)),
                "E:ID_INPUT_JOYSTICK=1\n",
            )?;
        }
        Ok(PadRoots { input, udev })
    }

    /// A device's emulators made in the game's allow list are shown in its device view.
    #[test]
    fn a_taking_device_shares_the_games_allow_list() -> Result<()> {
        let pads = LocalPads::with_controllers("i1", 0, Arc::new(|_, _| Ok(Box::new(Pad))));
        let shared = pads.devices();
        let adopted = Controllers::for_session_with("s2", vec![], None, vec![], shared.clone());
        let root = tempfile::tempdir()?;
        let _grant = adopted.devices().authorize(root.path().into())?;
        assert_eq!(pads.devices().granted(), [root.path().to_path_buf()]);
        Ok(())
    }
}
