//! `myclient controllers`: this device's controllers join a game another host streams to
//! some other screen. No window, renderer, decoder, game audio, capture, keyboard or mouse:
//! only the physical relay over `QuicRelay`, its seat replies, feedback and controller PCM.
//! The daemon (`host_daemon::controller_join`) owns this process; it passes the host, pinned
//! certificate, this device's key and the game on stdin and reads one `Progress` line per change.
//!
//! Holding Home (PS or Guide) for 2 s leaves; Home itself is never forwarded while joined.
//! Leaving sends Disconnect (the device's controllers only), never Close.
use super::{SessionMedia, TaggedFeedback, exit::NativeFeedbackDrain};
use anyhow::{Context, Result, bail};
use mss_transport::{MediaKind, Reassembler, bytes::Bytes, quinn};
use mygs_host::controller_attachments::{self, AttachReply, Refusal};
use mygs_host::controller_relay::{
    QuicRelay, RelayEvent, RelayTransport, Wire,
    bt_audio::{
        AudioStats, ControllerAudioOutput, UsbSpeakerRetry, controller_audio_bus, open_speaker,
    },
    native_client::NativeClient,
    pads::Pads,
};
use mygs_host::host_daemon::controller_join::{Bootstrap, ChildState, Progress};
use mygs_host::input_latency::InputLatency;
use mygs_host::{Action, Reply, Request};
use myinput::raw_family::Layout;
use myinput::{ControllerArrival, ControllerSnapshot};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

/// How long Home must stay down to leave.
pub const LEAVE_HOLD: Duration = Duration::from_millis(2000);
/// Canonical Guide bit (`pads::to_state`).
const GUIDE: u32 = 1 << 8;
/// PS in a USB-layout input report 01, at the layout's `ps_byte` (Bluetooth reports
/// arrive converted).
const PS_BIT: u8 = 1;

/// Which controller holds Home: a typed pad by slot and generation, or the raw-lane DualSense.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    Typed(u8, u64),
    Raw,
}
/// The Leave gesture, in relay time. Each controller times its own hold, so a second pad
/// cannot complete the first pad's; release, loss or a new generation starts again.
#[derive(Default)]
pub struct HomeHold {
    held: Vec<(Holder, Instant)>,
    fired: bool,
}
impl HomeHold {
    fn observe(&mut self, holder: Holder, pressed: bool, now: Instant) -> bool {
        let at = self.held.iter().position(|(h, _)| *h == holder);
        match (pressed, at) {
            (false, Some(i)) => {
                self.held.remove(i);
            }
            (true, None) => self.held.push((holder, now)),
            (true, Some(i)) if !self.fired && now.duration_since(self.held[i].1) >= LEAVE_HOLD => {
                self.fired = true;
                return true;
            }
            _ => {}
        }
        false
    }
    /// Clears Guide in every snapshot; true once when one pad has held it long enough.
    /// A typed pad missing from the snapshots is gone: its hold ends.
    pub fn typed(&mut self, snapshots: &mut [ControllerSnapshot], now: Instant) -> bool {
        self.held.retain(|(h, _)| match h {
            Holder::Typed(slot, generation) => snapshots
                .iter()
                .any(|s| (s.slot, s.generation) == (*slot, *generation)),
            Holder::Raw => true,
        });
        let mut leave = false;
        for snapshot in snapshots {
            let pressed = snapshot.state.buttons & GUIDE != 0;
            snapshot.state.buttons &= !GUIDE;
            let holder = Holder::Typed(snapshot.slot, snapshot.generation);
            leave |= self.observe(holder, pressed, now);
        }
        leave
    }
    /// Clears PS in a raw report, leaving every other field and its validity alone.
    fn raw(&mut self, report: &mut [u8], layout: Layout, now: Instant) -> bool {
        let Some(byte) = report.get_mut(layout.ps_byte()) else {
            return false;
        };
        let pressed = *byte & PS_BIT != 0;
        *byte &= !PS_BIT;
        self.observe(Holder::Raw, pressed, now)
    }
    /// One HID tick of the raw-lane DualSense: `report` is its new input, if any, and
    /// `live` whether its raw input may flow (connected and seated on the raw lane). A tick
    /// without a new report keeps a hold running; a lane that is not live ends it.
    pub fn raw_tick(
        &mut self,
        report: Option<&mut [u8]>,
        layout: Layout,
        live: bool,
        now: Instant,
    ) -> bool {
        match report {
            Some(report) if live => self.raw(report, layout, now),
            _ if live => false,
            _ => {
                self.held.retain(|(h, _)| *h != Holder::Raw);
                false
            }
        }
    }
}

/// The one request for a reliable relay event: an attach for arrivals, a depart for a departure.
pub fn attach_action(session_id: &str, event: &RelayEvent) -> Option<Action> {
    Some(match event {
        RelayEvent::Arrived(arrivals) => Action::AttachControllers {
            session_id: session_id.into(),
            arrivals: arrivals.clone(),
        },
        RelayEvent::Departed { slot, generation } => Action::DepartControllers {
            departures: vec![(*slot, *generation)],
        },
        RelayEvent::State(_) | RelayEvent::RawInput(_) => return None,
    })
}
/// Splits an announced batch by the host's reply: (seated, not seated). A raw offer the
/// host did not take plays typed (`Pads::not_seated` falls back for it).
pub fn split(
    arrivals: &[ControllerArrival],
    reply: &AttachReply,
) -> (Vec<ControllerArrival>, Vec<ControllerArrival>) {
    arrivals.iter().cloned().partition(|a| {
        reply.ok
            && reply.admitted.iter().any(|(slot, _)| *slot == a.slot)
            && (a.raw.is_none() || reply.raw == Some(a.slot))
    })
}
/// A refusal that ends the attachment (as opposed to one controller not seated).
fn fatal(reply: &AttachReply) -> Option<Refusal> {
    reply.reason.filter(|_| !reply.ok)
}
fn code(reason: Refusal) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "refused".into())
}
fn report(state: ChildState, reason: Option<&str>) {
    println!("{}", Progress::new(state, reason).line());
}

/// Reliable events go to one worker that sends them in order, a reply at a time.
struct Connection {
    connection: quinn::Connection,
    reliable: mpsc::Sender<RelayEvent>,
}
impl Wire for Connection {
    fn reliable(&mut self, event: RelayEvent) -> Result<()> {
        self.reliable
            .try_send(event)
            .map_err(|_| anyhow::anyhow!("controller events are not being sent"))
    }
    fn datagram(&mut self, packet: Bytes) -> Result<()> {
        self.connection.send_datagram(packet)?;
        Ok(())
    }
}

/// Reads the bootstrap from stdin and runs until Leave, refusal or host loss.
pub async fn run() -> Result<()> {
    let bootstrap = Bootstrap::read(std::io::stdin().lock())?;
    match joined(&bootstrap).await {
        Ok(()) => Ok(()),
        // The exit code says it; main maps it.
        Err(error) if mss_transport::is_revoked(&error) => Err(error),
        Err(error) => {
            report(ChildState::Failed, Some("host_lost"));
            Err(error)
        }
    }
}

async fn joined(b: &Bootstrap) -> Result<()> {
    let certificate = mygs_host::client_keys::certificate(&b.certificate)?;
    let me = b.identity.identity()?;
    let (endpoint, connection, _) =
        mss_transport::connect_as_with_socket_info(b.endpoint.parse()?, &certificate, &me).await?;
    super::greet(&connection).await?;
    let req = |action| Request {
        version: 1,
        credential: Default::default(),
        action,
    };
    let status: Reply = mss_transport::request(&connection, &req(Action::Status)).await?;
    if !controller_attachments::supported(status.server_capabilities.as_deref()) {
        report(ChildState::Failed, Some("unsupported"));
        bail!("the host does not take controllers from another device");
    }
    // The raw lane for a raw-family pad found now, or one plugged in or reconnected while
    // joined (the screen client's checks: `NativeClient::adopt_plugged_in`), unless one
    // failed to open here.
    let raw_families = status
        .server_capabilities
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|c| c == myinput::raw_family::CAPABILITY);
    let mut native = None;
    let mut raw_hotplug = std::env::var("MYGS_NATIVE_DUALSENSE").as_deref() != Ok("0");
    if raw_hotplug {
        for path in mygs_host::controller_relay::native_client::candidates(
            std::path::Path::new("/sys/class/hidraw"),
            std::path::Path::new("/dev"),
        ) {
            match NativeClient::open_for_host(&path, raw_families).await {
                Ok(client) => {
                    native = Some((client, path));
                    break;
                }
                Err(error) => {
                    raw_hotplug = false;
                    eprintln!(
                        "MyGS input: {} not forwarded natively: {error:#}",
                        path.display()
                    )
                }
            }
        }
    }
    let mut pads = Pads::open(
        native.as_ref().map(|(n, p)| (n.offer(), p.as_path())),
        raw_hotplug && native.is_none(),
    )?;
    pads.report_departures();
    let mut native = native.map(|(client, _)| client);
    // An input-v2 host takes every wire slot and the pad battery; an older one neither.
    let input_v2 = status
        .server_capabilities
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|c| c == myinput::INPUT_V2_CAPABILITY);
    if input_v2 {
        pads.allow_all_slots();
    }
    if status
        .server_capabilities
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|c| c == myinput::LAYOUTS_CAPABILITY)
    {
        pads.allow_layouts();
    }
    if status
        .server_capabilities
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|c| c == myinput::TRACKPADS_CAPABILITY)
    {
        pads.allow_trackpads();
    }
    // An empty attach takes the controllers role and its epoch; the pads announce next poll.
    let first: AttachReply = mss_transport::request(
        &connection,
        &req(Action::AttachControllers {
            session_id: b.session_id.clone(),
            arrivals: vec![],
        }),
    )
    .await?;
    if let Some(reason) = fatal(&first) {
        report(ChildState::Failed, Some(&code(reason)));
        bail!("the host refused the controllers: {reason:?}");
    }
    let epoch = first.epoch.context("attach reply without an epoch")?;
    if let Some(native) = &mut native {
        native.begin_attachment()?;
    }
    report(ChildState::Joined, None);
    eprintln!("MyGS input: controllers joined");

    let (reliable_tx, mut reliable_rx) = mpsc::channel::<RelayEvent>(64);
    let (reply_tx, mut replies) = mpsc::channel::<(RelayEvent, Result<AttachReply>)>(64);
    let worker = {
        let (connection, session) = (connection.clone(), b.session_id.clone());
        tokio::spawn(async move {
            while let Some(event) = reliable_rx.recv().await {
                let Some(action) = attach_action(&session, &event) else {
                    continue;
                };
                let ask = Request {
                    version: 1,
                    credential: Default::default(),
                    action,
                };
                let reply = mss_transport::request(&connection, &ask).await;
                if reply_tx.send((event, reply)).await.is_err() {
                    break;
                }
            }
        })
    };
    let mtu = connection
        .max_datagram_size()
        .context("host does not accept datagrams")?;
    let mut relay = QuicRelay::new(
        Connection {
            connection: connection.clone(),
            reliable: reliable_tx,
        },
        &b.session_id,
        epoch,
        mtu,
    );
    let (feedback_tx, mut feedback) = mpsc::channel::<TaggedFeedback>(32);
    let (speaker_tx, speaker) = watch::channel(None::<Arc<ControllerAudioOutput>>);
    let receiver = tokio::spawn(receive(connection.clone(), epoch, feedback_tx, speaker));
    let (mut drain, mut raw_feedback) = match native {
        Some(_) => {
            let (drain, rx) = NativeFeedbackDrain::start(connection.clone(), epoch);
            (Some(drain), rx)
        }
        None => (None, mpsc::channel(1).1),
    };
    let audio_stats = Arc::new(AudioStats::default());
    let (mut speaker_bus, mut usb_speaker) = (None, UsbSpeakerRetry::default());
    let mut home = HomeHold::default();
    let mut input_latency = InputLatency::default();
    let mut tick = tokio::time::interval(Duration::from_millis(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut hid_tick = tokio::time::interval(Duration::from_millis(1));
    hid_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (mut last_state, mut last_sent) = (None::<Vec<ControllerSnapshot>>, Instant::now());
    let (raw_open_tx, mut raw_open_rx) =
        mpsc::channel::<Result<(NativeClient, std::path::PathBuf)>>(1);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut fatal_reported = false;
    let ended: Result<&str> = async {
        loop {
            tokio::select! {
                _ = terminate.recv() => return Ok("asked"),
                _ = tokio::signal::ctrl_c() => return Ok("asked"),
                closed = connection.closed() => return if ended_by_host(&closed) {
                    Ok("ended")
                } else {
                    Err(anyhow::Error::from(closed))
                },
                _ = tick.tick() => {
                    let now = Instant::now();
                    input_latency.log_if_due(now, "client", "pad", 0);
                    let mut update = pads.poll()?;
                    if update.open_raw {
                        let tx = raw_open_tx.clone();
                        tokio::spawn(async move {
                            let _ = tx.send(NativeClient::open_plugged_in(raw_families).await).await;
                        });
                    }
                    for event in update.events() {
                        let RelayEvent::State(mut snapshots) = event else {
                            relay.send(event)?;
                            continue;
                        };
                        if home.typed(&mut snapshots, now) {
                            return Ok("home");
                        }
                        if !input_v2 {
                            snapshots.iter_mut().for_each(|s| s.state.battery = None);
                        }
                        // Change sends plus a 10 ms keepalive that renews the host lease.
                        if last_state.as_ref() != Some(&snapshots) || now.duration_since(last_sent) >= Duration::from_millis(10) {
                            input_latency.send(&update.reads, || relay.send(RelayEvent::State(snapshots.clone())))?;
                            (last_state, last_sent) = (Some(snapshots), now);
                        }
                    }
                }
                _ = hid_tick.tick(), if native.is_some() => {
                    let client = native.as_mut().expect("guarded");
                    client.reconnect().await;
                    pads.raw_link(client.connected(), client.reconnecting(), client.path());
                    let ready = pads.raw_ready();
                    let (mut input, read_at) = client.latest_timed_input()?
                        .map(|(report, at)| (report.to_vec(), at))
                        .unzip();
                    let live = ready && client.connected();
                    if home.raw_tick(input.as_deref_mut(), client.layout(), live, Instant::now()) {
                        return Ok("home");
                    }
                    if let (Some(input), Some(at)) = (input, read_at) && ready {
                        input_latency.send_raw(pads.raw_slot(), at, || relay.send(RelayEvent::RawInput(input)))?;
                    }
                    let bus = controller_audio_bus(client.audio_bus(), ready);
                    if bus != speaker_bus {
                        speaker_bus = bus;
                        usb_speaker.stop();
                        let speaker = match bus {
                            // USB audio opens once its device appears (the screen client's retry).
                            Some(myinput::rawhid::DualSenseBus::Usb) => {
                                usb_speaker.start(Instant::now());
                                None
                            }
                            bus => open_speaker(bus, client, &audio_stats),
                        };
                        speaker_tx.send_replace(speaker.map(Arc::new));
                    }
                    if let Some(speaker) = usb_speaker.poll(Instant::now(), mss_player::ControllerSpeaker::open) {
                        speaker_tx.send_replace(Some(Arc::new(ControllerAudioOutput::Usb(speaker))));
                    }
                }
                opened = raw_open_rx.recv() => {
                    let opened = opened.context("controller open ended")?;
                    if let Some(client) = NativeClient::adopt_plugged_in(opened, native.is_none(), &mut pads).await? {
                        if drain.is_none() {
                            let (started, rx) = NativeFeedbackDrain::start(connection.clone(), epoch);
                            (drain, raw_feedback) = (Some(started), rx);
                        }
                        native = Some(client);
                    }
                }
                reply = replies.recv() => {
                    let (event, reply) = reply.context("controller replies ended")?;
                    let RelayEvent::Arrived(arrivals) = event else { continue };
                    match reply {
                        Ok(reply) => {
                            if let Some(reason) = fatal(&reply) {
                                report(ChildState::Failed, Some(&code(reason)));
                                fatal_reported = true;
                                bail!("the host ended the attachment: {reason:?}");
                            }
                            let (seated, refused) = split(&arrivals, &reply);
                            pads.seated_in(&seated, &reply.admitted);
                            if !refused.is_empty() {
                                eprintln!("MyGS input: host refused {} controller(s)", refused.len());
                                pads.not_seated(&refused);
                            }
                        }
                        Err(error) => {
                            eprintln!("MyGS input: controller not announced: {error:#}");
                            pads.not_seated(&arrivals);
                        }
                    }
                }
                tagged = feedback.recv() => {
                    let (slot, generation, effect) = tagged.context("controller feedback ended")?;
                    pads.feedback(slot, generation, &effect);
                }
                raw = raw_feedback.recv(), if native.is_some() => match raw {
                    Some(Ok(report)) if pads.raw_ready() => native.as_mut().expect("guarded").feedback(&report)?,
                    Some(Ok(_)) => {}
                    Some(Err(error)) => { eprintln!("MyGS input: {error:#}"); raw_feedback = mpsc::channel(1).1; }
                    None => raw_feedback = mpsc::channel(1).1,
                },
            }
        }
    }
    .await;
    let ended = settle(ended, connection.close_reason(), fatal_reported);
    // Leave: released input first, then Disconnect, then every actuator and the guard off.
    if let Some(snapshots) = last_state.take() {
        let released = snapshots
            .into_iter()
            .map(|s| ControllerSnapshot {
                state: Default::default(),
                ..s
            })
            .collect();
        let _ = relay.send(RelayEvent::State(released));
    }
    if ended.as_ref().is_ok_and(|how| *how != "ended") {
        let leave = req(Action::Disconnect);
        let left = tokio::time::timeout(
            super::exit::DISCONNECT_DEADLINE,
            mss_transport::request::<_, AttachReply>(&connection, &leave),
        )
        .await;
        if !matches!(left, Ok(Ok(AttachReply { ok: true, .. }))) {
            eprintln!("MyGS input: Leave unacknowledged; the host ends the attachment on close");
        }
    }
    pads.stop_feedback();
    speaker_tx.send_replace(None);
    if let Some(client) = &mut native {
        let _ = client.feedback(&client.neutral_output());
        let _ = client.stop().await;
    }
    worker.abort();
    receiver.abort();
    connection.close(0u32.into(), b"controllers left");
    let _ = tokio::time::timeout(Duration::from_millis(500), endpoint.wait_idle()).await;
    let how = ended?;
    eprintln!("MyGS input: controllers left ({how})");
    report(ChildState::Left, None);
    Ok(())
}

/// The game ended (or trust was removed): a normal end, not a lost host.
fn ended_by_host(closed: &quinn::ConnectionError) -> bool {
    matches!(closed, quinn::ConnectionError::ApplicationClosed(close)
        if close.reason.as_ref() == controller_attachments::ENDED)
}

/// The host's ENDED close also fails the feedback and send branches, which may win the select.
fn settle(
    ended: Result<&str>,
    close: Option<quinn::ConnectionError>,
    fatal_reported: bool,
) -> Result<&str> {
    match ended {
        Err(_) if !fatal_reported && close.as_ref().is_some_and(ended_by_host) => Ok("ended"),
        ended => ended,
    }
}

/// Typed feedback and controller PCM of this attachment; anything else is ignored.
async fn receive(
    connection: quinn::Connection,
    epoch: u64,
    feedback: mpsc::Sender<TaggedFeedback>,
    speaker: watch::Receiver<Option<Arc<ControllerAudioOutput>>>,
) -> Result<()> {
    let mut rx = Reassembler::default();
    let mut media = SessionMedia::new(epoch);
    loop {
        let data = connection.read_datagram().await?;
        let Ok(Some(frame)) = rx.push(&data, Instant::now()) else {
            continue;
        };
        match frame.kind {
            MediaKind::ControllerAudio if frame.epoch == epoch => {
                let output = speaker.borrow().clone();
                if let Some(output) = output
                    && let Err(error) = output.push(&frame.payload)
                {
                    eprintln!("MyGS controller audio: {error:#}");
                }
            }
            MediaKind::Feedback | MediaKind::Control => {
                if let Ok(Some(tagged)) = media.accept(frame, Instant::now()) {
                    let _ = feedback.try_send(tagged);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "controllers_only_tests.rs"]
mod tests;
