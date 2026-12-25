use anyhow::{Result, bail};
use bytes::Bytes;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub const MAX_FRAME: usize = 4 * 1024 * 1024;
pub const MAX_PENDING_FRAMES: usize = 8;
pub const MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;
pub const FRAME_TTL: Duration = Duration::from_millis(250);
pub const HEADER_LEN: usize = 24;
pub const EPOCH_HEADER_LEN: usize = 32;
pub const TIMED_HEADER_LEN: usize = 40;
/// `MGS4`: the timed header plus the host's encode time in microseconds. Sent only
/// to a receiver that listed `frame-timing-v1`.
pub const STAMPED_HEADER_LEN: usize = 44;
/// `MGS5`: the stamped header plus the host's present-to-encoder-input time in microseconds.
pub const CAPTURE_STAMPED_HEADER_LEN: usize = 48;
pub const MAX_PTS_NS: u64 = i64::MAX as u64;
const MAX_FRAGMENTS: usize = 4096;

pub(crate) fn datagram_header(packet: &[u8]) -> Option<(u8, usize)> {
    match packet.get(..4)? {
        b"MGS1" => Some((1, HEADER_LEN)),
        b"MGS2" => Some((2, EPOCH_HEADER_LEN)),
        b"MGS3" => Some((3, TIMED_HEADER_LEN)),
        b"MGS4" => Some((4, STAMPED_HEADER_LEN)),
        b"MGS5" => Some((5, CAPTURE_STAMPED_HEADER_LEN)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MediaKind {
    Video = 1,
    Audio = 2,
    Input = 3,
    Feedback = 4,
    Parity = 5,
    HidInput = 6,
    /// Client-to-host control (payload byte 1 = request an IDR keyframe).
    Control = 7,
    /// Host-to-client DualSense speaker + haptics: 5 ms of S16LE 4-channel
    /// 48 kHz PCM (FL/FR speaker, RL/RR haptic actuators).
    ControllerAudio = 8,
    /// Client-to-host microphone: one 20 ms mono 48 kHz Opus packet, the frame id counting
    /// packets. Sent only to a host listing [`MICROPHONE_CAPABILITY`]; an older host fails
    /// to parse the kind and drops the datagram.
    Microphone = 9,
}
/// Listed in the Status reply by a host that takes `MediaKind::Microphone` datagrams.
pub const MICROPHONE_CAPABILITY: &str = "microphone-v1";
/// Whether a client may send `MediaKind::Microphone`: only to a host that lists the capability.
pub fn microphone_supported(server_capabilities: &[String]) -> bool {
    server_capabilities
        .iter()
        .any(|capability| capability == MICROPHONE_CAPABILITY)
}
impl TryFrom<u8> for MediaKind {
    type Error = anyhow::Error;
    fn try_from(value: u8) -> Result<Self> {
        match value {
            1 => Ok(Self::Video),
            2 => Ok(Self::Audio),
            3 => Ok(Self::Input),
            4 => Ok(Self::Feedback),
            5 => Ok(Self::Parity),
            6 => Ok(Self::HidInput),
            7 => Ok(Self::Control),
            8 => Ok(Self::ControllerAudio),
            9 => Ok(Self::Microphone),
            _ => bail!("invalid media kind"),
        }
    }
}
/// First payload byte of a `MediaKind::Control` frame: ask the encoder for an IDR keyframe.
pub const CONTROL_KEYFRAME: u8 = 1;
/// First payload byte of a `MediaKind::Control` frame: the game metric keys this client
/// shows, as `{"keys":["game_fps",...]}` after the byte. An empty list means none.
pub const CONTROL_METRIC_KEYS: u8 = 2;
/// Epoch of host-to-client `MediaKind::Control` notices. Never a media epoch, so a receiver
/// that predates notices drops them with its other stale-epoch frames.
pub const NOTICE_EPOCH: u64 = u64::MAX;
/// Notice payload byte: no UDP media hello reached the host, so media stays on QUIC.
pub const NOTICE_UDP_BLOCKED: u8 = 1;
/// The stable code receivers print for [`NOTICE_UDP_BLOCKED`].
pub const UDP_BLOCKED_CODE: &str = "udp-media-blocked";
/// What a receiver shows for [`NOTICE_UDP_BLOCKED`].
pub const UDP_BLOCKED_TEXT: &str = "UDP media port blocked, using the slower path";

/// The notice datagram (one fragment) telling the receiver UDP media is blocked.
pub fn udp_blocked_notice(frame_id: u64) -> Result<Bytes> {
    let mut parts = fragment_epoch(
        MediaKind::Control,
        NOTICE_EPOCH,
        frame_id,
        &[NOTICE_UDP_BLOCKED],
        1200,
    )?;
    Ok(parts.remove(0))
}

/// Whether a received frame is the host's UDP-blocked notice.
pub fn is_udp_blocked_notice(frame: &MediaFrame) -> bool {
    frame.kind == MediaKind::Control
        && frame.epoch == NOTICE_EPOCH
        && frame.payload == [NOTICE_UDP_BLOCKED]
}

const NOTICE_CONTROLLER_MOTION: u8 = 2;

/// A gyro sampling lease for one controller generation in an input epoch. Older
/// receivers ignore it as stale media because the wire epoch is NOTICE_EPOCH.
pub fn controller_motion_notice(
    input_epoch: u64,
    frame_id: u64,
    slot: u8,
    generation: u64,
    mtu: usize,
) -> Result<Vec<Bytes>> {
    let mut payload = [0; 18];
    payload[0] = NOTICE_CONTROLLER_MOTION;
    payload[1..9].copy_from_slice(&input_epoch.to_be_bytes());
    payload[9] = slot;
    payload[10..].copy_from_slice(&generation.to_be_bytes());
    fragment_epoch(MediaKind::Control, NOTICE_EPOCH, frame_id, &payload, mtu)
}

pub fn decode_controller_motion_notice(frame: &MediaFrame) -> Option<(u64, u8, u64)> {
    if frame.kind != MediaKind::Control || frame.epoch != NOTICE_EPOCH {
        return None;
    }
    let payload: &[u8; 18] = frame.payload.as_slice().try_into().ok()?;
    (payload[0] == NOTICE_CONTROLLER_MOTION).then(|| {
        (
            u64::from_be_bytes(payload[1..9].try_into().unwrap()),
            payload[9],
            u64::from_be_bytes(payload[10..].try_into().unwrap()),
        )
    })
}

/// First payload byte of a `MediaKind::Control` frame between `ref-invalidate-v1` peers, then
/// two big-endian access unit ids. Receiver to host: units `first..=last` are lost, repair the
/// stream without a keyframe. Host to receiver: unit `last` is a recovery point that
/// references no unit from `first` on. Bytes 3 (delivery report), 4 (route tag) and 5
/// (drop report) are taken.
pub const CONTROL_FRAMES_LOST: u8 = 6;
pub fn encode_frames_lost(first: u64, last: u64) -> Vec<u8> {
    let mut out = vec![CONTROL_FRAMES_LOST];
    out.extend(first.to_be_bytes());
    out.extend(last.to_be_bytes());
    out
}
/// The `(first, last)` of a `CONTROL_FRAMES_LOST` payload, or `None` for anything else.
pub fn decode_frames_lost(payload: &[u8]) -> Option<(u64, u64)> {
    let body: &[u8; 16] = payload
        .strip_prefix(&[CONTROL_FRAMES_LOST])?
        .try_into()
        .ok()?;
    let first = u64::from_be_bytes(body[..8].try_into().unwrap());
    let last = u64::from_be_bytes(body[8..].try_into().unwrap());
    (first <= last).then_some((first, last))
}
/// Most keys one message may name (the catalog holds at most 64).
pub const MAX_METRIC_KEYS: usize = 64;

/// Whether `key` has the catalog key shape `^[a-z][a-z0-9_]{0,31}$`.
pub fn is_metric_key(key: &str) -> bool {
    let b = key.as_bytes();
    (1..=32).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}
/// Control payload announcing the metric keys a client shows. Invalid keys are refused.
pub fn encode_metric_keys(keys: &[String]) -> Result<Vec<u8>> {
    if keys.len() > MAX_METRIC_KEYS || !keys.iter().all(|k| is_metric_key(k)) {
        bail!("invalid metric keys");
    }
    let mut out = vec![CONTROL_METRIC_KEYS];
    out.extend(serde_json::to_vec(&serde_json::json!({ "keys": keys }))?);
    Ok(out)
}
/// The keys of a `CONTROL_METRIC_KEYS` payload (de-duplicated, order kept), or `None` when
/// the payload is another control message or malformed.
pub fn decode_metric_keys(payload: &[u8]) -> Option<Vec<String>> {
    let (first, body) = payload.split_first()?;
    if *first != CONTROL_METRIC_KEYS || body.len() > 4096 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let list = value.get("keys")?.as_array()?;
    if list.len() > MAX_METRIC_KEYS {
        return None;
    }
    let mut keys: Vec<String> = Vec::new();
    for key in list {
        let key = key.as_str().filter(|k| is_metric_key(k))?;
        if !keys.iter().any(|k| k == key) {
            keys.push(key.to_owned());
        }
    }
    Some(keys)
}

#[derive(Debug, PartialEq, Eq)]
pub struct MediaFrame {
    pub kind: MediaKind,
    pub epoch: u64,
    pub pts_ns: Option<u64>,
    pub frame_id: u64,
    pub payload: Vec<u8>,
}

/// Fragment one frame into datagrams no larger than `mtu`, including framing.
/// Every nonfinal chunk has ceil(frame_len / fragment_count) payload bytes.
pub fn epoch_for_session(session: &str) -> Result<u64> {
    if session.len() != 64 || !session.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid stream generation")
    }
    let epoch = u64::from_str_radix(&session[..16], 16)?;
    if epoch == 0 {
        bail!("zero stream epoch is reserved for legacy media")
    }
    Ok(epoch)
}
pub fn fragment(kind: MediaKind, frame_id: u64, payload: &[u8], mtu: usize) -> Result<Vec<Bytes>> {
    fragment_inner(kind, 0, frame_id, None, None, None, payload, mtu, 1)
}
pub fn fragment_epoch(
    kind: MediaKind,
    epoch: u64,
    frame_id: u64,
    payload: &[u8],
    mtu: usize,
) -> Result<Vec<Bytes>> {
    fragment_inner(kind, epoch, frame_id, None, None, None, payload, mtu, 2)
}
pub fn fragment_timed(
    kind: MediaKind,
    epoch: u64,
    frame_id: u64,
    pts_ns: u64,
    payload: &[u8],
    mtu: usize,
) -> Result<Vec<Bytes>> {
    fragment_inner(
        kind,
        epoch,
        frame_id,
        Some(pts_ns),
        None,
        None,
        payload,
        mtu,
        3,
    )
}
/// Like [`fragment_timed`] with the host's time in microseconds in the `MGS4` header.
pub fn fragment_stamped(
    kind: MediaKind,
    epoch: u64,
    frame_id: u64,
    pts_ns: u64,
    host_us: u32,
    payload: &[u8],
    mtu: usize,
) -> Result<Vec<Bytes>> {
    fragment_inner(
        kind,
        epoch,
        frame_id,
        Some(pts_ns),
        Some(host_us),
        None,
        payload,
        mtu,
        4,
    )
}
/// Stamp video data for a `frame-timing-v2` receiver. Each unknown time is `u32::MAX`.
pub fn fragment_capture_stamped(
    epoch: u64,
    frame_id: u64,
    pts_ns: u64,
    host_us: Option<u32>,
    capture_us: Option<u32>,
    payload: &[u8],
    mtu: usize,
) -> Result<Vec<Bytes>> {
    fragment_inner(
        MediaKind::Video,
        epoch,
        frame_id,
        Some(pts_ns),
        Some(host_us.unwrap_or(u32::MAX)),
        Some(capture_us.unwrap_or(u32::MAX)),
        payload,
        mtu,
        5,
    )
}

#[allow(clippy::too_many_arguments)]
fn fragment_inner(
    kind: MediaKind,
    epoch: u64,
    frame_id: u64,
    pts_ns: Option<u64>,
    host_us: Option<u32>,
    capture_us: Option<u32>,
    payload: &[u8],
    mtu: usize,
    version: u8,
) -> Result<Vec<Bytes>> {
    if pts_ns.is_some_and(|pts| pts > MAX_PTS_NS) {
        bail!("source PTS exceeds attachment time bound")
    }
    let (magic, header_len) = match version {
        5 => (b"MGS5", CAPTURE_STAMPED_HEADER_LEN),
        4 => (b"MGS4", STAMPED_HEADER_LEN),
        3 => (b"MGS3", TIMED_HEADER_LEN),
        2 => (b"MGS2", EPOCH_HEADER_LEN),
        _ => (b"MGS1", HEADER_LEN),
    };
    if payload.is_empty() || payload.len() > MAX_FRAME {
        bail!("invalid media frame size");
    }
    if !(header_len + 1..=65535).contains(&mtu) {
        bail!("invalid datagram MTU");
    }
    let count = payload.len().div_ceil(mtu - header_len);
    if count > MAX_FRAGMENTS {
        bail!("too many media fragments");
    }
    let chunk = payload.len().div_ceil(count);
    let mut packets = Vec::with_capacity(count);
    for (index, data) in payload.chunks(chunk).enumerate() {
        let mut packet = Vec::with_capacity(header_len + data.len());
        packet.extend_from_slice(magic);
        packet.push(kind as u8);
        packet.push(0);
        packet.extend_from_slice(&(index as u16).to_be_bytes());
        packet.extend_from_slice(&(count as u16).to_be_bytes());
        packet.extend_from_slice(&[0, 0]);
        if version >= 2 {
            packet.extend_from_slice(&epoch.to_be_bytes());
        }
        packet.extend_from_slice(&frame_id.to_be_bytes());
        packet.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        if let Some(pts) = pts_ns {
            packet.extend_from_slice(&pts.to_be_bytes());
        }
        if let Some(host) = host_us {
            packet.extend_from_slice(&host.to_be_bytes());
        }
        if let Some(capture) = capture_us {
            packet.extend_from_slice(&capture.to_be_bytes());
        }
        packet.extend_from_slice(data);
        packets.push(Bytes::from(packet));
    }
    Ok(packets)
}
struct Partial {
    created: Instant,
    total: usize,
    pts_ns: Option<u64>,
    fragments: Fragments,
}
/// One destination for all shards, filled in wire or access-unit order by offset.
pub(crate) struct Fragments {
    present: Vec<bool>,
    pub(crate) received: usize,
    pub(crate) payload: Vec<u8>,
}
impl Fragments {
    pub(crate) fn new(count: usize, total: usize) -> Self {
        Self {
            present: vec![false; count],
            received: 0,
            payload: vec![0; total],
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.present.len()
    }

    pub(crate) fn missing(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.present.len()).filter(|&index| !self.present[index])
    }

    /// True for a new shard, false for an identical duplicate.
    pub(crate) fn insert(&mut self, index: usize, offset: usize, bytes: &[u8]) -> Result<bool, ()> {
        let target = &mut self.payload[offset..][..bytes.len()];
        if self.present[index] {
            return if target == bytes { Ok(false) } else { Err(()) };
        }
        target.copy_from_slice(bytes);
        self.present[index] = true;
        self.received += 1;
        Ok(true)
    }
}
/// Evidence for bounded reassembly. `frame_id` is a wire shard ID for
/// wire_fragment/fec events, the first wire shard ID for fec_cache events,
/// and an access-unit ID for access_unit events.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ReassemblyEvent {
    pub stage: &'static str,
    pub reason: &'static str,
    pub epoch: u64,
    pub frame_id: u64,
    pub pts_ns: Option<u64>,
    pub received: usize,
    pub expected: usize,
    pub age_ns: u64,
}
pub(crate) fn age_ns(now: Instant, since: Instant) -> u64 {
    now.saturating_duration_since(since)
        .as_nanos()
        .min(u64::MAX as u128) as u64
}
/// Observers run on the media receive path: they must not block, lock or print. Count with
/// atomics or send on a channel, and report from a tick. None is installed in ordinary operation.
pub type ReassemblyObserver = std::sync::Arc<dyn Fn(ReassemblyEvent) + Send + Sync>;
/// Bounded unreliable-frame reassembly. Each session/connection needs its own instance.
#[derive(Default)]
pub struct Reassembler {
    frames: HashMap<(u64, MediaKind, u64), Partial>,
    observer: Option<ReassemblyObserver>,
    reserved: usize,
    oldest: Option<Instant>,
    // The host repeats the same stamp on every video shard. Keep recent PTS in arrival order
    // to count each frame once even if a few frames interleave over UDP.
    stamped_frames: [Option<(u64, u64)>; MAX_PENDING_FRAMES],
    host_time: TimingMean,
    capture_time: TimingMean,
}
#[derive(Default)]
struct TimingMean {
    sum_us: u64,
    count: u32,
}
impl TimingMean {
    fn add(&mut self, us: u32) {
        self.sum_us += u64::from(us);
        self.count += 1;
    }

    fn take_ms(&mut self) -> Option<f64> {
        let t = std::mem::take(self);
        (t.count != 0).then(|| t.sum_us as f64 / f64::from(t.count) / 1000.0)
    }
}
/// A v4/v5 video datagram's timing stamp, repeated on every shard of its frame.
struct Stamp {
    key: Option<(u64, u64)>,
    host_us: Option<u32>,
    capture_us: Option<u32>,
}

impl Reassembler {
    /// Count each frame's stamp once, from its first accepted datagram.
    fn record_stamp(&mut self, stamp: Option<Stamp>) {
        let Some(stamp) = stamp else { return };
        if self.stamped_frames.contains(&stamp.key) {
            return;
        }
        self.stamped_frames.rotate_right(1);
        self.stamped_frames[0] = stamp.key;
        if let Some(us) = stamp.host_us {
            self.host_time.add(us);
        }
        if let Some(us) = stamp.capture_us {
            self.capture_time.add(us);
        }
    }

    /// Mean encode time in milliseconds over the frames stamped since the last call, or `None`
    /// when the host sent none (an older host, or timing not negotiated).
    pub fn take_host_time_ms(&mut self) -> Option<f64> {
        self.host_time.take_ms()
    }
    /// Mean present-to-encoder-input time over known stamps since the last call.
    pub fn take_capture_time_ms(&mut self) -> Option<f32> {
        self.capture_time.take_ms().map(|ms| ms as f32)
    }
    pub fn observe(&mut self, observer: ReassemblyObserver) {
        self.observer = Some(observer);
    }
    fn report(
        &self,
        key: (u64, MediaKind, u64),
        frame: &Partial,
        reason: &'static str,
        now: Instant,
    ) {
        if key.1 == MediaKind::Video
            && let Some(observer) = &self.observer
        {
            observer(ReassemblyEvent {
                stage: "wire_fragment",
                reason,
                epoch: key.0,
                frame_id: key.2,
                pts_ns: frame.pts_ns,
                received: frame.fragments.received,
                expected: frame.fragments.len(),
                age_ns: age_ns(now, frame.created),
            });
        }
    }
    pub fn pending_frames(&self) -> usize {
        self.frames.len()
    }
    pub fn pending_bytes(&self) -> usize {
        self.reserved
    }
    pub fn expire(&mut self, now: Instant) {
        if self
            .oldest
            .is_none_or(|at| now.saturating_duration_since(at) < FRAME_TTL)
        {
            return;
        }
        if self.observer.is_some() {
            for (&key, frame) in &self.frames {
                if now.saturating_duration_since(frame.created) >= FRAME_TTL {
                    self.report(key, frame, "expiry", now);
                }
            }
        }
        self.frames
            .retain(|_, frame| now.saturating_duration_since(frame.created) < FRAME_TTL);
        self.reserved = 0;
        self.oldest = None;
        for frame in self.frames.values() {
            self.reserved += frame.total;
            self.oldest = Some(
                self.oldest
                    .map_or(frame.created, |old| old.min(frame.created)),
            );
        }
    }
    pub fn push(&mut self, packet: &[u8], now: Instant) -> Result<Option<MediaFrame>> {
        self.push_reusing(packet, now, &mut Vec::new())
    }

    /// Use the loop's scratch allocation for a complete single-datagram frame.
    pub fn push_reusing(
        &mut self,
        packet: &[u8],
        now: Instant,
        scratch: &mut Vec<u8>,
    ) -> Result<Option<MediaFrame>> {
        self.expire(now);
        if packet.len() < HEADER_LEN {
            bail!("invalid datagram header");
        }
        let Some((version, header_len)) = datagram_header(packet) else {
            bail!("invalid datagram header");
        };
        if packet.len() < header_len {
            bail!("truncated epoch header")
        }
        let epoch = if version >= 2 {
            u64::from_be_bytes(packet[12..20].try_into().unwrap())
        } else {
            0
        };
        let position = if version >= 2 { 20 } else { 12 };
        let pts_ns = if version >= 3 {
            Some(u64::from_be_bytes(packet[32..40].try_into().unwrap()))
        } else {
            None
        };
        if pts_ns.is_some_and(|pts| pts > MAX_PTS_NS) {
            bail!("invalid source PTS")
        }

        if packet.len() > 65535 || packet[5] != 0 || packet[10..12] != [0, 0] {
            bail!("invalid datagram flags/size");
        }
        let kind = MediaKind::try_from(packet[4])?;
        if version == 5 && kind != MediaKind::Video {
            bail!("capture stamp requires video data");
        }
        let index = u16::from_be_bytes(packet[6..8].try_into().unwrap()) as usize;
        let count = u16::from_be_bytes(packet[8..10].try_into().unwrap()) as usize;
        let id = u64::from_be_bytes(packet[position..position + 8].try_into().unwrap());
        let total =
            u32::from_be_bytes(packet[position + 8..position + 12].try_into().unwrap()) as usize;
        if total == 0
            || total > MAX_FRAME
            || count == 0
            || count > MAX_FRAGMENTS
            || count > total
            || index >= count
        {
            bail!("invalid fragment bounds");
        }
        let chunk = total.div_ceil(count);
        let offset = index * chunk;
        if offset >= total {
            bail!("fragment exceeds frame");
        }
        let expected = chunk.min(total - offset);
        if packet.len() - header_len != expected {
            bail!("incorrect fragment length");
        }
        // Header count must exactly match the number of nonempty chunks.
        if (count - 1) * chunk >= total {
            bail!("invalid fragment count");
        }
        // Counted only once the datagram is accepted into a frame.
        let stamp = (version >= 4 && kind == MediaKind::Video).then(|| {
            let host_us = u32::from_be_bytes(packet[40..44].try_into().unwrap());
            let capture_us = (version == 5)
                .then(|| u32::from_be_bytes(packet[44..48].try_into().unwrap()))
                .filter(|&us| us != u32::MAX);
            Stamp {
                key: pts_ns.map(|pts| (epoch, pts)),
                host_us: (version == 4 || host_us != u32::MAX).then_some(host_us),
                capture_us,
            }
        });
        let key = (epoch, kind, id);
        if let Some(frame) = self.frames.get(&key) {
            if frame.total != total || frame.fragments.len() != count || frame.pts_ns != pts_ns {
                bail!("conflicting fragment metadata");
            }
        } else {
            while self.frames.len() >= MAX_PENDING_FRAMES
                || self.reserved + total > MAX_PENDING_BYTES
            {
                let oldest = self
                    .frames
                    .iter()
                    .min_by_key(|(_, f)| f.created)
                    .map(|(k, _)| *k);
                if let Some(oldest) = oldest {
                    let removed = self.frames.remove(&oldest).unwrap();
                    self.report(oldest, &removed, "budget_eviction", now);
                    self.reserved -= removed.total;
                } else {
                    bail!("frame cannot fit reassembly budget");
                }
            }
            if count == 1 {
                self.record_stamp(stamp);
                scratch.clear();
                scratch.extend_from_slice(&packet[header_len..]);
                return Ok(Some(MediaFrame {
                    kind,
                    epoch,
                    pts_ns,
                    frame_id: id,
                    payload: std::mem::take(scratch),
                }));
            }
            self.oldest = Some(self.oldest.map_or(now, |old| old.min(now)));
            self.frames.insert(
                key,
                Partial {
                    created: now,
                    total,
                    pts_ns,
                    fragments: Fragments::new(count, total),
                },
            );
            self.reserved += total;
        }
        let frame = self.frames.get_mut(&key).unwrap();
        let data = &packet[header_len..];
        if !frame
            .fragments
            .insert(index, offset, data)
            .map_err(|()| anyhow::anyhow!("conflicting duplicate fragment"))?
        {
            if kind == MediaKind::Video
                && let Some(observer) = &self.observer
            {
                observer(ReassemblyEvent {
                    stage: "wire_fragment",
                    reason: "duplicate_fragment",
                    epoch,
                    frame_id: id,
                    pts_ns,
                    received: frame.fragments.received,
                    expected: frame.fragments.len(),
                    age_ns: age_ns(now, frame.created),
                });
            }
            return Ok(None);
        }
        self.record_stamp(stamp);
        if self.frames[&key].fragments.received != count {
            return Ok(None);
        }
        let frame = self.frames.remove(&key).unwrap();
        self.reserved -= frame.total;
        if self.frames.is_empty() {
            self.oldest = None;
        }
        Ok(Some(MediaFrame {
            kind,
            epoch,
            pts_ns,
            frame_id: id,
            payload: frame.fragments.payload,
        }))
    }
}
