//! Extra viewers of the running game (build list 151): the screen's capture packets are
//! copied to one bounded lane per viewer, and each lane has its own sender (its own route,
//! FEC, pacing and audio encoder). Viewers share the lead's video format and encode.
//! Startup and recovery can replay a recent random-access chain on one lane.
use super::*;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

/// A viewer's connection is closed with this text and the connection-ended code when
/// the screen it followed left or changed its stream: no failure, and an old receiver still
/// reads the untyped text it always did.
pub const ENDED: &[u8] = b"viewing ended";
fn ended_code() -> quinn::VarInt {
    mss_transport::CloseReason::ConnectionEnded.code().into()
}
/// About a second of audio. Bound video by bytes as well as by packet count.
const BACKLOG: usize = 256;
const VIDEO_BYTES: usize = 8 * 1024 * 1024;
/// One lane gets at most one IDR out of the shared encoder in this long, whether the lane
/// asks (joined, fell behind, still waiting) or its viewer does: it is an IDR for the
/// screen too.
const KEYFRAME_RETRY: Duration = Duration::from_secs(1);

struct Sender {
    rate: bitrate::Lane,
    task: JoinHandle<()>,
}

type Packet = mss_capture::CapturePacket;

pub(super) struct Replay {
    pub frames: Vec<Arc<Packet>>,
    /// Wire pacing cap, including headers and parity.
    pub wire_kbps: u32,
}

struct Picture {
    packet: Packet,
    replay: Option<Replay>,
    generation: u64,
}

struct QueuedPicture {
    picture: Picture,
    _bytes: OwnedSemaphorePermit,
}

#[derive(Default)]
struct Recovery {
    waiting: bool,
    try_cache: bool,
    asked: Option<Instant>,
    recovery_cap: Option<u32>,
}

impl Recovery {
    fn wait(&mut self, try_cache: bool) {
        self.waiting = true;
        self.try_cache = try_cache;
        self.recovery_cap = None;
    }

    fn ask(&mut self, now: Instant) -> bool {
        let due = self
            .asked
            .is_none_or(|at| now.saturating_duration_since(at) >= KEYFRAME_RETRY);
        if due {
            self.asked = Some(now);
        }
        due
    }

    fn replay(&mut self, cache: &bootstrap::Cache, now: Instant, wire_kbps: u32) -> Option<Replay> {
        if !self.waiting || !std::mem::take(&mut self.try_cache) {
            return None;
        }
        let wire_kbps = self
            .recovery_cap
            .take()
            .map_or(wire_kbps, |cap| cap.min(wire_kbps));
        let frames = cache.snapshot(now, wire_kbps)?;
        self.waiting = false;
        Some(Replay { frames, wire_kbps })
    }

    fn picture(
        &mut self,
        packet: &Packet,
        cache: &bootstrap::Cache,
        now: Instant,
        wire_kbps: u32,
    ) -> Option<Picture> {
        let replay = if self.waiting && !packet.keyframe {
            if packet.recovery_after.is_some() {
                self.try_cache = false;
                return None;
            }
            Some(self.replay(cache, now, wire_kbps)?)
        } else {
            None
        };
        self.waiting = false;
        self.try_cache = false;
        Some(Picture {
            packet: packet.clone(),
            replay,
            generation: 0,
        })
    }
}

struct Lane {
    connection: usize,
    /// The epoch its packets carry (a staged lead's is the session's input epoch).
    epoch: u64,
    /// A screen staged by Play here: silent until it leads, and told of its first picture.
    muted: bool,
    first: Option<oneshot::Sender<Instant>>,
    ready: bool,
    video: mpsc::Sender<QueuedPicture>,
    video_bytes: Arc<Semaphore>,
    audio: mpsc::Sender<Packet>,
    gate: Arc<VideoGate>,
    recovery: Recovery,
    sender: Option<Sender>,
    _cursor: cursor::Member,
}
impl Lane {
    fn send_picture(&mut self, mut picture: Picture, now: Instant, ask: &mut bool) -> bool {
        picture.generation = self.gate.generation();
        if let Ok(bytes) = self
            .video_bytes
            .clone()
            .try_acquire_many_owned(picture.packet.payload.len() as u32)
        {
            match self.video.try_send(QueuedPicture {
                picture,
                _bytes: bytes,
            }) {
                Ok(()) => {
                    // A recovered picture is decodable: a keyframe or a replayed chain.
                    if let Some(first) = self.first.take() {
                        let _ = first.send(now);
                    }
                    return true;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => return false,
                Err(mpsc::error::TrySendError::Full(_)) => {}
            }
        }
        self.recovery.wait(false);
        *ask |= self.recovery.ask(now);
        true
    }
}
impl Drop for Lane {
    fn drop(&mut self) {
        if let Some(sender) = &self.sender {
            sender.task.abort();
        }
    }
}

/// A screen staged by Play here: what its own attachment needs once it leads.
pub(super) struct StagedLead {
    connection: usize,
    peer: quinn::Connection,
    route: MediaRoute,
    capabilities: crate::ClientCapabilities,
    fec_enabled: bool,
}

/// Even pictures already queued at the sender belong to the old chain after suspension.
#[derive(Default)]
pub(super) struct VideoGate(std::sync::atomic::AtomicU64);
impl VideoGate {
    pub fn generation(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
    fn suspended(&self) -> bool {
        !self.generation().is_multiple_of(2)
    }
    fn set(&self, suspended: bool) -> bool {
        if self.suspended() == suspended {
            return false;
        }
        self.0.fetch_add(1, Ordering::AcqRel);
        true
    }
}

struct Stream {
    lanes: Vec<Lane>,
    cache: bootstrap::Cache,
    codec: VideoCodec,
    skip_cache_pts: Option<u64>,
    lead: Recovery,
    lead_replay: Option<Replay>,
    wire_kbps: u32,
}

impl Default for Stream {
    fn default() -> Self {
        Self {
            lanes: Vec::new(),
            cache: Default::default(),
            codec: VideoCodec::H264,
            skip_cache_pts: None,
            lead: Default::default(),
            lead_replay: None,
            wire_kbps: 10_000,
        }
    }
}

/// One producer and the receiver lanes of its stream.
#[derive(Clone)]
pub(super) struct Hub {
    stream: Arc<std::sync::Mutex<Stream>>,
    pub(super) cursor: cursor::Group,
    cursor_lead: Arc<std::sync::Mutex<Option<cursor::Member>>>,
    lead_gate: Arc<VideoGate>,
    lead_feedback: bitrate::Feedback,
    lead_gone: Arc<tokio::sync::watch::Sender<bool>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new(cursor::Group::default())
    }
}
impl Hub {
    pub(super) fn new(cursor: cursor::Group) -> Self {
        Self {
            stream: Arc::default(),
            cursor,
            cursor_lead: Arc::default(),
            lead_gate: Arc::default(),
            lead_feedback: bitrate::Feedback::default(),
            lead_gone: Arc::new(tokio::sync::watch::Sender::new(false)),
        }
    }
    pub(super) fn attach_lead(&self, connection: usize, capable: bool) {
        *self.cursor_lead.lock().unwrap() = Some(self.cursor.add(connection, capable));
    }
    pub fn configure(&self, codec: VideoCodec, kbps: u32, skip_cache_pts: Option<u64>) {
        let mut stream = self.stream();
        stream.cache.clear();
        stream.codec = codec;
        stream.wire_kbps = replay_rate(kbps);
        stream.skip_cache_pts = skip_cache_pts;
    }
    pub(super) fn leave_lead(&self) {
        self.cursor_lead.lock().unwrap().take();
        self.lead_gone.send_replace(true);
        self.lead_gate.set(false);
    }
    pub fn lead_feedback(&self) -> &bitrate::Feedback {
        &self.lead_feedback
    }
    pub fn has_original_lead(&self) -> bool {
        !*self.lead_gone.borrow()
    }
    async fn lead_gone(&self) {
        let _ = self.lead_gone.subscribe().wait_for(|gone| *gone).await;
    }
    fn stream(&self) -> std::sync::MutexGuard<'_, Stream> {
        self.stream.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn len(&self) -> usize {
        self.stream().lanes.len()
    }
    pub(super) fn contains(&self, connection: usize) -> bool {
        self.stream()
            .lanes
            .iter()
            .any(|lane| lane.connection == connection)
    }
    #[cfg(test)]
    fn add(&self, connection: usize, ready: bool, cursor_capable: bool) -> ViewerPackets {
        self.add_lane(connection, ready, 0, false, cursor_capable).0
    }
    /// `add` with the lane's epoch; a staged lane is silent and reports its first picture.
    fn add_lane(
        &self,
        connection: usize,
        ready: bool,
        epoch: u64,
        staged: bool,
        cursor_capable: bool,
    ) -> (ViewerPackets, Option<oneshot::Receiver<Instant>>) {
        let (first, picture) = if staged {
            let (first, picture) = oneshot::channel();
            (Some(first), Some(picture))
        } else {
            (None, None)
        };
        let (video, pictures) = mpsc::channel(BACKLOG);
        let (audio, sound) = mpsc::channel(BACKLOG);
        let gate = Arc::<VideoGate>::default();
        let mut stream = self.stream();
        stream.lanes.retain(|lane| lane.connection != connection);
        stream.lanes.push(Lane {
            connection,
            epoch,
            muted: staged,
            first,
            ready,
            video,
            video_bytes: Arc::new(Semaphore::new(VIDEO_BYTES)),
            audio,
            gate: gate.clone(),
            recovery: Recovery {
                waiting: true,
                try_cache: true,
                ..Default::default()
            },
            sender: None,
            _cursor: self.cursor.add(connection, cursor_capable),
        });
        let packets = ViewerPackets {
            pictures,
            sound,
            gate,
            replay: None,
        };
        (packets, picture)
    }
    /// The staged screen leads now: it hears the game from here on.
    pub(super) fn unmute(&self, connection: usize) {
        if let Some(lane) = self
            .stream()
            .lanes
            .iter_mut()
            .find(|lane| lane.connection == connection)
        {
            lane.muted = false;
        }
    }
    /// The epoch the lane of `connection` sends with.
    pub(super) fn epoch_of(&self, connection: usize) -> Option<u64> {
        self.stream()
            .lanes
            .iter()
            .find(|lane| lane.connection == connection)
            .map(|lane| lane.epoch)
    }
    /// Every viewer but `keep` ends as in `clear`; `keep`'s lane ends with its feed.
    pub(super) fn end_except(&self, keep: usize) {
        self.stream().lanes.retain(|lane| {
            if lane.connection == keep {
                return true;
            }
            if let Some(sender) = &lane.sender {
                sender.rate.route.peer().close(ended_code(), ENDED);
            }
            false
        });
    }
    fn set_sender(&self, connection: usize, sender: Sender) {
        match self
            .stream()
            .lanes
            .iter_mut()
            .find(|lane| lane.connection == connection)
        {
            Some(lane) => lane.sender = Some(sender),
            None => sender.task.abort(),
        }
    }
    #[cfg(test)]
    pub(super) fn add_rate_test_lane(&self, id: usize, rate: bitrate::Lane) {
        let packets = self.add(id, true, false);
        let task = tokio::spawn(async move {
            std::future::pending::<()>().await;
            drop(packets);
        });
        self.set_sender(id, Sender { rate, task });
    }
    fn ready(&self, connection: usize) {
        if let Some(lane) = self
            .stream()
            .lanes
            .iter_mut()
            .find(|lane| lane.connection == connection)
        {
            lane.ready = true;
        }
    }
    pub(super) fn remove(&self, connection: usize) {
        let mut stream = self.stream();
        stream.lanes.retain(|lane| lane.connection != connection);
        if stream.lanes.is_empty() {
            stream.cache.clear();
        }
    }
    /// Every lane ends without a close: their connections carry on elsewhere.
    pub(super) fn drop_lanes(&self) {
        let lanes = std::mem::take(&mut self.stream().lanes);
        drop(lanes);
    }
    pub(super) fn clear(&self) {
        self.end(ended_code(), ENDED);
    }
    fn end(&self, code: quinn::VarInt, reason: &[u8]) {
        let mut stream = self.stream();
        for lane in stream.lanes.drain(..) {
            if let Some(sender) = &lane.sender {
                sender.rate.route.peer().close(code, reason);
            }
        }
        stream.cache.clear();
        stream.lead = Recovery::default();
        stream.lead_replay = None;
        self.lead_gate.set(false);
    }
    pub(super) fn delivery_report(
        &self,
        connection: usize,
        frame: &MediaFrame,
        report: DeliveryReport,
        now: Instant,
    ) {
        if let Some(sender) = self
            .stream()
            .lanes
            .iter()
            .find(|lane| lane.connection == connection)
            .and_then(|lane| lane.sender.as_ref())
        {
            sender
                .rate
                .route
                .receive_delivery_report(frame.epoch, frame.frame_id, report);
            sender.rate.feedback.accept(frame, frame.epoch, true, now);
        }
    }
    pub(super) fn rate_lanes(&self) -> Vec<bitrate::Lane> {
        self.stream()
            .lanes
            .iter()
            .filter(|lane| lane.ready)
            .filter_map(|lane| lane.sender.as_ref().map(|sender| sender.rate.clone()))
            .collect()
    }
    pub(super) fn apply_rate(
        &self,
        lead: usize,
        kbps: u32,
        suspended: &[usize],
        replay_caps: &[(usize, u32)],
    ) {
        let mut stream = self.stream();
        stream.wire_kbps = replay_rate(kbps);
        let suspend_lead = self.has_original_lead() && suspended.contains(&lead);
        let cap = |id| {
            replay_caps
                .iter()
                .find_map(|&(lane, cap)| (lane == id).then_some(cap))
        };
        if self.lead_gate.set(suspend_lead) {
            stream.lead.wait(true);
            stream.lead.recovery_cap = cap(lead);
            stream.lead_replay = None;
        }
        for lane in &mut stream.lanes {
            if lane.gate.set(suspended.contains(&lane.connection)) {
                lane.recovery.wait(true);
                lane.recovery.recovery_cap = cap(lane.connection);
            }
        }
    }
    /// A cold lane can first try the cache. Subsequent explicit loss requests keep their
    /// own limiter. Suspended lanes never ask for a shared keyframe.
    pub(super) fn keyframe_due(&self, connection: usize, now: Instant) -> bool {
        self.stream()
            .lanes
            .iter_mut()
            .find(|lane| lane.connection == connection)
            .is_some_and(|lane| {
                !lane.gate.suspended() && !lane.recovery.try_cache && lane.recovery.ask(now)
            })
    }

    #[cfg(test)]
    pub(super) fn offer(&self, packet: &Packet, now: Instant) -> bool {
        self.distribute(packet, now).1
    }

    // Return whether to pass the packet, request an IDR, and take a lead replay.
    fn distribute(&self, packet: &Packet, now: Instant) -> (bool, bool, bool) {
        let mut stream = self.stream();
        let Stream {
            lanes,
            cache,
            codec,
            skip_cache_pts,
            lead,
            lead_replay,
            wire_kbps,
        } = &mut *stream;
        if lanes.is_empty() && !lead.waiting {
            return (true, false, false);
        }
        let mut ask = false;
        if packet.kind == mss_capture::CaptureKind::Audio {
            // Some sources emit no video while the picture is still. The audio
            // clock can start a waiting lane even in that case.
            lanes.retain_mut(|lane| {
                if !lane.ready {
                    return true;
                }
                // Audio plays on one device: a staged screen gets none until it leads, but
                // the audio clock still starts its first picture.
                if !lane.muted
                    && lane
                        .audio
                        .try_send(packet.clone())
                        .is_err_and(|error| matches!(error, mpsc::error::TrySendError::Closed(_)))
                {
                    return false;
                }
                if !lane.gate.suspended() && lane.recovery.waiting {
                    if let Some(mut replay) = lane.recovery.replay(cache, now, *wire_kbps)
                        && let Some(last) = replay.frames.pop()
                    {
                        return lane.send_picture(
                            Picture {
                                packet: (*last).clone(),
                                replay: Some(replay),
                                generation: 0,
                            },
                            now,
                            &mut ask,
                        );
                    }
                    ask |= lane.recovery.ask(now);
                }
                true
            });
            if lanes.is_empty() {
                cache.clear();
                lead.try_cache = false;
            }
            if self.has_original_lead() && !self.lead_gate.suspended() && lead.waiting {
                *lead_replay = lead.replay(cache, now, *wire_kbps);
                if lead.waiting {
                    ask |= lead.ask(now);
                }
            }
            return (true, ask, lead_replay.is_some());
        }
        lanes.retain_mut(|lane| {
            if !lane.ready || lane.gate.suspended() {
                return !lane.video.is_closed();
            }
            if let Some(picture) = lane.recovery.picture(packet, cache, now, *wire_kbps) {
                return lane.send_picture(picture, now, &mut ask);
            }
            ask |= lane.recovery.ask(now);
            true
        });
        if lanes.is_empty() {
            cache.clear();
            lead.try_cache = false;
        }

        let pass = if !self.has_original_lead() {
            true
        } else if self.lead_gate.suspended() {
            false
        } else if !lead.waiting {
            true
        } else if let Some(picture) = lead.picture(packet, cache, now, *wire_kbps) {
            *lead_replay = picture.replay;
            true
        } else {
            ask |= lead.ask(now);
            false
        };
        if *skip_cache_pts == Some(packet.pts_ns) {
            *skip_cache_pts = None;
        } else if !lanes.is_empty() {
            cache.record(packet, now, *codec);
        }
        (pass, ask, lead_replay.is_some())
    }
}

fn replay_rate(kbps: u32) -> u32 {
    // Leave room for framing and FEC while catching up to live video.
    kbps.saturating_mul(2).max(1000)
}

struct ViewerPackets {
    pictures: mpsc::Receiver<QueuedPicture>,
    sound: mpsc::Receiver<Packet>,
    gate: Arc<VideoGate>,
    replay: Option<Replay>,
}

impl ViewerPackets {
    fn picture(&mut self, picture: Picture) -> Packet {
        self.replay = picture.replay;
        picture.packet
    }

    #[cfg(test)]
    fn try_recv(&mut self) -> Result<Packet, mpsc::error::TryRecvError> {
        self.pictures
            .try_recv()
            .map(|queued| self.picture(queued.picture))
    }
}

impl PacketSource for ViewerPackets {
    async fn next(&mut self) -> Result<Packet> {
        loop {
            tokio::select! {
                biased;
                audio = self.sound.recv() => return audio.context("viewer audio lane closed"),
                video = self.pictures.recv() => {
                    let picture = video.context("viewer video lane closed")?.picture;
                    if picture.generation == self.gate.generation() {
                        return Ok(self.picture(picture));
                    }
                }
            }
        }
    }
    fn take_replay(&mut self) -> Option<Replay> {
        self.replay.take()
    }
    fn video_gate(&self) -> Option<Arc<VideoGate>> {
        Some(self.gate.clone())
    }
}

pub(super) struct Tee<S, F> {
    pub source: S,
    pub hub: Hub,
    pub keyframe: F,
    pub replay_pending: bool,
}
impl<S: PacketSource + Send, F: FnMut() + Send> PacketSource for Tee<S, F> {
    async fn next(&mut self) -> Result<Packet> {
        loop {
            let packet = self.source.next().await?;
            let (pass, ask, replay_pending) = self.hub.distribute(&packet, Instant::now());
            self.replay_pending = replay_pending;
            if ask {
                (self.keyframe)();
            }
            if pass || !self.hub.has_original_lead() {
                return Ok(packet);
            }
        }
    }

    fn take_replay(&mut self) -> Option<Replay> {
        if std::mem::take(&mut self.replay_pending) {
            self.hub.stream().lead_replay.take()
        } else {
            None
        }
    }
    fn video_gate(&self) -> Option<Arc<VideoGate>> {
        Some(self.hub.lead_gate.clone())
    }
}

/// Keep producing for joined screens after the original lead disconnects.
pub(super) async fn outlive_lead<S: PacketSource + Send, F: FnMut() + Send>(
    sent: Result<()>,
    tee: &mut Tee<S, F>,
) -> Result<()> {
    let error = match sent {
        Err(error) if super::attachment::is_peer_disconnect(&error) => error,
        other => return other,
    };
    tee.hub.leave_lead();
    while tee.hub.len() > 0 {
        tee.next().await?;
    }
    Err(error)
}

pub(super) async fn until_lead_gone(
    hub: &Hub,
    send: impl Future<Output = Result<()>>,
) -> Result<()> {
    tokio::select! {
        sent = send => sent,
        () = hub.lead_gone() => Err(quinn::ConnectionError::LocallyClosed.into()),
    }
}

impl<S: PacketSource + Send> PacketSource for &mut S {
    async fn next(&mut self) -> Result<Packet> {
        (**self).next().await
    }
    fn take_replay(&mut self) -> Option<Replay> {
        (**self).take_replay()
    }
    fn video_gate(&self) -> Option<Arc<VideoGate>> {
        (**self).video_gate()
    }
}

impl PacketSource for mpsc::Receiver<Packet> {
    async fn next(&mut self) -> Result<Packet> {
        self.recv().await.context("viewer lane closed")
    }
}

/// Whether a viewer can decode the screen's picture and play its sound as they are. One
/// encode serves everyone and the viewer fits the picture with bars, so the size, rate and
/// codec it would have asked for itself (`max_*`, `preferred_codec`) do not matter; only its
/// decoders do: the codec, the reported size and rate limits, HDR, ten-bit and 4:4:4.
pub fn accepts(
    capabilities: &crate::ClientCapabilities,
    video: &VideoConfig,
    audio_codec: mss_audio::AudioCodec,
    audio_channels: Option<u8>,
) -> bool {
    let decoders = capabilities.decoders.as_deref();
    // Rejects malformed capabilities the same way a screen's request is.
    crate::negotiate_video(video, capabilities).is_ok()
        && capabilities.codecs.contains(&video.codec)
        && crate::receiver_caps::lists(decoders, video)
        && (!video.hdr || capabilities.hdr)
        // Without a report, ten-bit decode is known only from a receiver that offers HDR.
        && (!video.is_ten_bit() || capabilities.hdr || decoders.is_some_and(|d| !d.is_empty()))
        && (!video.chroma_444
            || crate::receiver_caps::chroma_444(&capabilities.receiver_capabilities, video))
        && capabilities.audio_codecs.contains(&audio_codec)
        && audio_channels.is_none_or(|channels| capabilities.audio_channels >= Some(channels))
}

/// What a viewer is told about the stream it joined.
pub struct Watching {
    pub media_udp: Option<crate::MediaUdp>,
    pub video: VideoConfig,
    pub audio_codec: mss_audio::AudioCodec,
    pub audio_layout: mss_audio::AudioLayout,
    /// The media epoch of the screen's stream, which the viewer's packets carry.
    pub epoch: u64,
    /// The screen's stream carries no audio, so neither does the viewer's.
    pub audio_off: bool,
}

impl Watching {
    fn of(spec: &attachment::AttachmentSpec, media_udp: Option<crate::MediaUdp>) -> Self {
        Self {
            media_udp,
            video: spec.video.clone(),
            audio_codec: spec.audio_codec,
            audio_layout: spec.audio_layout,
            epoch: spec.epoch,
            audio_off: spec.audio_plan.off,
        }
    }
}

impl RunningGame {
    /// The format an extra viewer must take: the screen's common-clock stream, when one is
    /// attached and settled.
    pub fn viewer_format(&self) -> Option<(VideoConfig, mss_audio::AudioCodec, Option<u8>)> {
        let spec = self.attachment_spec.as_ref()?;
        (self.peer.is_some()
            && spec.clock == crate::CaptureClockMode::Common
            && spec.epoch == self.media_epoch)
            .then(|| {
                (
                    spec.video.clone(),
                    spec.audio_codec,
                    (spec.audio_layout != mss_audio::AudioLayout::Stereo)
                        .then_some(spec.audio_layout.channels() as u8),
                )
            })
    }
    pub fn open_cursor(&self, connection: usize) -> Option<CursorSubscription> {
        // Native draws its own picture, even when the game runs inside Streamscope.
        if !matches!(self.compositor.source, VideoSource::OwnedPipeWire { .. }) {
            return None;
        }
        self.viewers
            .cursor
            .open(connection, self.compositor.cursor.as_ref()?.subscribe())
    }

    pub fn viewers(&self) -> usize {
        self.viewers.len()
    }
    pub fn viewer_on(&self, connection: usize) -> bool {
        self.viewers.contains(connection)
    }
    /// Release media after the Watch reply is on the peer, for this format only.
    pub fn start_viewer(&self, connection: usize, epoch: u64) {
        if self.media_epoch == epoch {
            self.viewers.ready(connection);
        }
    }
    pub fn unwatch(&mut self, connection: usize) {
        self.viewers.remove(connection);
        if self.staged_on(connection) {
            self.staged_lead = None;
        }
    }
    /// Whether `connection` is the screen staged by Play here, not yet the lead.
    pub fn staged_on(&self, connection: usize) -> bool {
        self.staged_lead
            .as_ref()
            .is_some_and(|staged| staged.connection == connection)
    }
    /// Release the staged screen's media once its Stream reply is on the peer.
    pub fn start_staged(&self, connection: usize) {
        if self.staged_on(connection) {
            self.viewers.ready(connection);
        }
    }
    /// The attachment the screen's queries describe: after a staged switch, the new lead's
    /// (its capabilities and route) until the rebuild that makes it the attachment.
    pub(super) fn lead_spec(&self) -> Option<&attachment::AttachmentSpec> {
        self.next_lead.as_deref().or(self.attachment_spec.as_ref())
    }
    /// The lead left and a joined screen leads now: the old lead's input is released, while
    /// capture, encoder, format and every lane keep running (no format event, same epochs).
    /// Its attachment stops sending to it once its lanes are the only receivers.
    /// Keyboard, mouse and touch go to `lead`, the promoted screen's connection, and so do
    /// the screen's pad feedback and controller audio (`peer`). Attached controllers,
    /// a joined screen's own seats, keep their seats and feedback routes.
    pub fn release_lead(&mut self, lead: Option<quinn::Connection>) {
        self.viewers.leave_lead();
        // The new lead counts its input from its own start; the old lead's connection
        // no longer reaches the screen (`attachments::lane`).
        self.tracker = myinput::InputTracker::new(self.session_id.clone());
        self.pad_mouse.release();
        self.text.clear();
        self.controller.reset_screen_input_latency();
        let _ = self.controller.release_screen();
        self.screen_desktop = InputState::default();
        let _ = self.send_desktop();
        self.close_native_feedback();
        if let Some(lead) = lead {
            self.peer = Some(lead);
        }
        self.sync_output();
    }
    /// The game ends for everyone: each joined screen is told how.
    pub fn end_viewers(&self, end: mss_transport::CloseReason) {
        let (code, text) = end.close_args();
        self.viewers.leave_lead();
        self.viewers.end(code, text);
    }
    /// Adds `peer` as a viewer of the screen's stream: its own route and sender, fed from
    /// the screen's packets, starting at a keyframe asked for now.
    pub async fn watch(
        &mut self,
        connection: usize,
        peer: &quinn::Connection,
        listener_ip: std::net::IpAddr,
        capabilities: &crate::ClientCapabilities,
    ) -> Result<Watching> {
        let epoch = self.media_epoch;
        let (watching, _) =
            Box::pin(self.add_lane(connection, peer, listener_ip, capabilities, epoch, false))
                .await?;
        Ok(watching)
    }
    /// Play here on a game another screen shows: `peer` gets the
    /// running stream as a silent lane with no input, before the old screen closes. It takes
    /// part in the shared rate like a joined screen. Its packets carry the session's input
    /// epoch, which a lead reads from the session id. The receiver fires at its first
    /// decodable picture (a cached chain or a keyframe); `cut_over` makes it the lead.
    pub async fn stage_lead(
        &mut self,
        connection: usize,
        peer: &quinn::Connection,
        listener_ip: std::net::IpAddr,
        capabilities: &crate::ClientCapabilities,
    ) -> Result<(Watching, oneshot::Receiver<Instant>)> {
        let epoch = self.input_epoch;
        let (watching, first) =
            Box::pin(self.add_lane(connection, peer, listener_ip, capabilities, epoch, true))
                .await?;
        Ok((
            watching,
            first.expect("a staged lane reports its first picture"),
        ))
    }
    /// The staged screen on `connection` leads: it hears the game, and keyboard, mouse,
    /// touch and the screen's pads come from `lead` from its own first packet. Whatever the
    /// old lead held is released, and its stream stops while every joined screen keeps its
    /// lane, format and epoch (as when a lead leaves, which also carries the encoder's rate
    /// target over to the shared rate).
    ///
    /// The next media rebuild (`begin_live_media`) moves the stream onto the new lead's own
    /// route with its capabilities, so its rate control and live settings work from then on.
    ///
    /// `limits` is the owner's host-wide limit, weighed against the new lead's own; `self_stream`
    /// says the new lead is this host's own screen, which on Automatic takes the fixed loopback
    /// rate instead of adapting.
    pub fn cut_over(
        &mut self,
        connection: usize,
        lead: quinn::Connection,
        limits: crate::quality::StreamLimits,
        self_stream: bool,
    ) {
        self.viewers.unmute(connection);
        let staged = self
            .staged_lead
            .take()
            .filter(|staged| staged.connection == connection);
        if let (Some(staged), Some(spec)) = (staged, &self.attachment_spec) {
            let staged = *staged;
            let caps = staged.capabilities;
            let mut next = spec.clone();
            // The lane ran in the input epoch (`stage_lead`); the rebuild's format follows it.
            next.epoch = self.input_epoch;
            next.peer = staged.peer;
            next.media_route = staged.route;
            next.fec_enabled = staged.fec_enabled;
            next.video_transport = caps.video_transport.unwrap_or(crate::VideoTransport::Quic);
            next.pacing = caps.pacing.unwrap_or(false);
            // Its own network: no learned route, and Automatic when it asked for it.
            next.route = None;
            next.limit_kbps = limits.attach(&caps).max_kbps;
            next.loopback_rate = self_stream && caps.bitrate_kbps.is_none();
            if next.loopback_rate {
                next.wire_total = None;
                next.bitrate_feedback = None;
                next.video.bitrate_kbps = bitrate::loopback_kbps(&next.video, next.limit_kbps);
            } else {
                next.bitrate_feedback = (caps.adaptive_bitrate && caps.bitrate_kbps.is_none())
                    .then(|| bitrate::Feedback::new(None));
            }
            next.capabilities = caps;
            self.next_lead = Some(Box::new(next));
        }
        self.release_lead(Some(lead));
    }
    /// Whether a staged switch's new lead still waits for its own attachment.
    pub fn lead_pending(&self) -> bool {
        self.next_lead.is_some()
    }
    async fn add_lane(
        &mut self,
        connection: usize,
        peer: &quinn::Connection,
        listener_ip: std::net::IpAddr,
        capabilities: &crate::ClientCapabilities,
        epoch: u64,
        staged: bool,
    ) -> Result<(Watching, Option<oneshot::Receiver<Instant>>)> {
        self.viewer_format().context("no screen to watch")?;
        let spec = self.attachment_spec.as_ref().expect("checked above");
        let (fec_enabled, adaptive_fec) =
            fec_policy::attachment_mode(capabilities, self.fec_enabled, spec.clock);
        // The fixed media port is the screen's: a viewer's socket takes a free one.
        let mut route = MediaRoute::quic(peer.clone())
            .with_adaptive_fec(adaptive_fec)
            .with_reed_solomon(fec_policy::reed_solomon(
                capabilities,
                fec_enabled,
                spec.clock,
            ))
            .with_qos(self.media_qos)
            .with_udp_batching(self.udp_batching)
            .with_packet_size(crate::receiver_caps::packet_size(
                &capabilities.receiver_capabilities,
            ))
            .with_media_aead(crate::receiver_caps::media_aead(
                &capabilities.receiver_capabilities,
            ))
            .with_frame_timing(capabilities)
            .with_media_sequence(capabilities.media_sequence == Some(true));
        let media_udp = route
            .negotiate(
                listener_ip,
                capabilities
                    .video_transport
                    .unwrap_or(crate::VideoTransport::Quic),
            )
            .await;
        let mut watching = Watching::of(spec, media_udp);
        watching.epoch = epoch;
        // The viewer cannot steer the shared encoder: its pacing starts from the screen's rate.
        let pacer = capabilities.pacing.unwrap_or(false).then(|| FramePacing {
            pacer: Pacer::half_frame(spec.video.fps),
            initial_kbps: spec.video.bitrate_kbps,
            bitrate: None,
        });
        let audio_fec = fec_policy::audio(capabilities, fec_enabled);
        let (packets, first) = self.viewers.add_lane(
            connection,
            false,
            epoch,
            staged,
            cursor::capable(capabilities),
        );
        let audio_plan = crate::AudioPlan {
            off: spec.audio_plan.off,
            ..Default::default()
        };
        let rate = bitrate::Lane {
            route: route.clone(),
            feedback: bitrate::Feedback::default(),
            audio_kbps: bitrate::lane_audio_kbps(
                spec.audio_codec,
                spec.audio_layout,
                audio_plan,
                audio_fec,
            ),
            fec_enabled,
        };
        let (audio_codec, audio_layout) = (spec.audio_codec, spec.audio_layout);
        let lane_route = route.clone();
        let hub = self.viewers.clone();
        let task = tokio::spawn(async move {
            let ended = send_clocked_packets(
                packets,
                &lane_route,
                epoch,
                audio_codec,
                audio_layout,
                // A viewer asked for no audio options: today's 5 ms frames, audio on.
                audio_plan,
                fec_enabled,
                audio_fec,
                pacer.as_ref(),
                Arc::default(),
            )
            .await;
            if let Err(error) = ended {
                mygs_library::log::line("host", &format!("viewer sender ended: {error}"));
            }
            hub.remove(connection);
        });
        if staged {
            self.staged_lead = Some(Box::new(StagedLead {
                connection,
                peer: peer.clone(),
                route: route.clone(),
                capabilities: capabilities.clone(),
                fec_enabled,
            }));
        }
        self.viewers.set_sender(connection, Sender { rate, task });
        Ok((watching, first))
    }
}

#[cfg(test)]
#[path = "runtime_viewers_tests.rs"]
mod tests;
