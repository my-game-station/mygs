//! Bounded whole-AU lane. IDs are assigned before admission so shedding is
//! visible to the receiver's reference-continuity gate.
use super::timeline::Timeline;
use super::*;
use std::sync::atomic::AtomicUsize;
use tokio::sync::mpsc;

pub(super) struct FramePacing {
    pub pacer: Pacer,
    pub initial_kbps: u32,
    pub bitrate: Option<mss_capture::BitrateControl>,
}

impl FramePacing {
    pub fn target_kbps(&self) -> u32 {
        self.bitrate
            .as_ref()
            .map_or(self.initial_kbps, mss_capture::BitrateControl::target_kbps)
    }
}

const MAX_UNITS: usize = 8;
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum FrameTiming {
    Off,
    Encode,
    Capture,
}

impl FrameTiming {
    pub(super) fn for_receiver(caps: &crate::ClientCapabilities) -> Self {
        if caps.frame_timing_v2 == Some(true) {
            Self::Capture
        } else if caps.frame_timing == Some(true) {
            Self::Encode
        } else {
            Self::Off
        }
    }

    fn stamp(self, packet: &mss_capture::CapturePacket) -> FrameStamp {
        match self {
            Self::Off => FrameStamp::None,
            Self::Encode => packet.encode_ns.map_or(FrameStamp::None, |ns| {
                FrameStamp::Encode((ns / 1000).min(u64::from(u32::MAX)) as u32)
            }),
            Self::Capture => {
                // MGS5 reserves the largest wire value for an unknown measurement.
                let wire_us = |ns: u64| u32::try_from(ns / 1000).ok().filter(|&us| us != u32::MAX);
                FrameStamp::Capture {
                    host_us: packet.encode_ns.and_then(wire_us),
                    capture_us: packet.capture_ns.and_then(wire_us),
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum FrameStamp {
    None,
    Encode(u32),
    Capture {
        host_us: Option<u32>,
        capture_us: Option<u32>,
    },
}

struct Batch {
    frames: Vec<MediaFrame>,
    bytes: usize,
    reserved: Arc<AtomicUsize>,
    identity: (u64, u64, u64),
    sent: bool,
    gate: Option<(Arc<viewers::VideoGate>, u64)>,
    wire_kbps: Option<u32>,
    waiting: bool,
    queued: Arc<AtomicUsize>,
    replaying: Arc<AtomicUsize>,
    keyframe: bool,
    stamp: FrameStamp,
}
impl Batch {
    fn dequeue(&mut self) {
        if std::mem::take(&mut self.waiting) {
            self.queued.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
impl Drop for Batch {
    fn drop(&mut self) {
        self.reserved.fetch_sub(self.bytes, Ordering::AcqRel);
        self.dequeue();
        if self.wire_kbps.is_some() {
            self.replaying.fetch_sub(1, Ordering::AcqRel);
        }
        if !self.sent {
            trace("sender_cancelled", self.identity, None);
        }
    }
}
pub(super) struct VideoQueue {
    units: AccessUnitEncoder,
    send: mpsc::Sender<Batch>,
    reserved: Arc<AtomicUsize>,
    dropped: u64,
    queued: Arc<AtomicUsize>,
    replaying: Arc<AtomicUsize>,
    replay_kbps: Option<u32>,
    pub(super) gate: Option<Arc<viewers::VideoGate>>,
    timeline: Arc<Timeline>,
    pub(super) frame_timing: FrameTiming,
    /// AU shard size for the route's carrier, set before each push.
    pub(super) shard_bytes: usize,
}
pub(super) struct VideoReceiver {
    receive: mpsc::Receiver<Batch>,
    timeline: Arc<Timeline>,
}
#[cfg(test)]
pub(super) fn lane() -> (VideoQueue, VideoReceiver) {
    lane_with_adaptive_fec(false, Arc::default())
}

pub(super) fn lane_with_adaptive_fec(
    adaptive: bool,
    timeline: Arc<Timeline>,
) -> (VideoQueue, VideoReceiver) {
    mss_media::diagnostics::init();
    let (send, receive) = mpsc::channel(MAX_UNITS + bootstrap::MAX_FRAMES);
    (
        VideoQueue {
            units: if adaptive {
                AccessUnitEncoder::with_adaptive_fec()
            } else {
                AccessUnitEncoder::default()
            },
            send,
            reserved: Arc::new(AtomicUsize::new(0)),
            dropped: 0,
            queued: Arc::default(),
            replaying: Arc::default(),
            replay_kbps: None,
            gate: None,
            timeline: timeline.clone(),
            frame_timing: FrameTiming::Off,
            shard_bytes: mss_transport::AU_SHARD_BYTES,
        },
        VideoReceiver { receive, timeline },
    )
}
impl VideoQueue {
    /// The access unit id the next pushed packet gets.
    pub fn next_id(&self) -> u64 {
        self.units.next_access_unit_id()
    }
    pub fn push(&mut self, epoch: u64, packet: mss_capture::CapturePacket) -> Result<()> {
        let cap = if self.replaying.load(Ordering::Acquire) == 0 {
            None
        } else {
            self.replay_kbps
        };
        self.push_at(epoch, &packet, cap)
    }

    pub fn push_replay(
        &mut self,
        epoch: u64,
        packet: &mss_capture::CapturePacket,
        wire_kbps: u32,
    ) -> Result<()> {
        self.replay_kbps = Some(wire_kbps);
        self.push_at(epoch, packet, Some(wire_kbps))
    }

    fn push_at(
        &mut self,
        epoch: u64,
        packet: &mss_capture::CapturePacket,
        wire_kbps: Option<u32>,
    ) -> Result<()> {
        let identity = (epoch, self.units.next_access_unit_id(), packet.pts_ns);
        trace("encoded", identity, Some(&packet.payload));
        let frames =
            self.units
                .encode_sized(epoch, packet.pts_ns, &packet.payload, self.shard_bytes)?;
        // Include vector storage as well as all shard headers and payloads.
        let bytes = frames.capacity() * std::mem::size_of::<MediaFrame>()
            + frames.iter().map(|f| f.payload.capacity()).sum::<usize>();
        let cap = if wire_kbps.is_some() || self.replaying.load(Ordering::Acquire) != 0 {
            MAX_UNITS + bootstrap::MAX_FRAMES
        } else {
            MAX_UNITS
        };
        if self.queued.load(Ordering::Acquire) >= cap {
            self.dropped += 1;
            trace("admission_count", identity, None);
        } else if self
            .reserved
            .try_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                old.checked_add(bytes).filter(|total| *total <= MAX_BYTES)
            })
            .is_err()
        {
            self.dropped += 1;
            trace("admission_bytes", identity, None);
        } else {
            self.queued.fetch_add(1, Ordering::AcqRel);
            if wire_kbps.is_some() {
                self.replaying.fetch_add(1, Ordering::AcqRel);
            }
            let batch = Batch {
                frames,
                bytes,
                reserved: self.reserved.clone(),
                identity,
                sent: false,
                gate: self
                    .gate
                    .as_ref()
                    .map(|gate| (gate.clone(), gate.generation())),
                wire_kbps,
                waiting: true,
                queued: self.queued.clone(),
                replaying: self.replaying.clone(),
                keyframe: packet.keyframe,
                stamp: self.frame_timing.stamp(packet),
            };
            match self.send.try_send(batch) {
                Ok(()) => {
                    trace("admitted", identity, None);
                    self.timeline
                        .captured(epoch, identity.1, packet, false, Instant::now());
                    return Ok(());
                }
                Err(mpsc::error::TrySendError::Full(mut b)) => {
                    b.sent = true;
                    self.dropped += 1;
                    trace("admission_count", identity, None);
                }
                Err(mpsc::error::TrySendError::Closed(mut b)) => {
                    b.sent = true;
                    trace("admission_closed", identity, None);
                    anyhow::bail!("video sender closed")
                }
            }
        }
        self.timeline
            .captured(epoch, identity.1, packet, true, Instant::now());
        // Log first and powers of two: bounded diagnostic volume under overload.
        if self.dropped.is_power_of_two() {
            mygs_library::log::line(
                "host",
                &format!(
                    "MyGS video whole-AU queue dropped={} pts_ns={}",
                    self.dropped, packet.pts_ns
                ),
            );
        }
        Ok(())
    }
}
impl VideoReceiver {
    pub async fn run(
        mut self,
        route: &MediaRoute,
        fec_enabled: bool,
        pacer: Option<&FramePacing>,
    ) -> Result<()> {
        // One parity shard per four originals matches the fixed XOR overhead.
        let encoder = |width| match route.reed_solomon() {
            true => FecEncoder::reed_solomon(width),
            false => FecEncoder::adaptive(width),
        };
        let mut fec = fec_enabled.then(|| match route.reed_solomon() {
            true => encoder(4),
            false => FecEncoder::default(),
        });
        while let Some(mut batch) = self.receive.recv().await {
            batch.dequeue();
            if batch
                .gate
                .as_ref()
                .is_some_and(|(gate, generation)| gate.generation() != *generation)
            {
                continue;
            }
            trace("send_begin", batch.identity, None);
            // Keep all shards of the AU on one carrier, including its parity.
            let sink = route.current();
            if let Some(width) = route.fec_width(batch.keyframe) {
                fec = (width != 0).then(|| encoder(width));
            }
            let start = Instant::now();
            let result = if pacer.is_some() || batch.wire_kbps.is_some() {
                send_paced_batch(
                    sink,
                    batch.frames.drain(..),
                    &mut fec,
                    pacer,
                    batch.wire_kbps,
                    batch.stamp,
                )
                .await
            } else {
                send_batch(sink, batch.frames.drain(..), &mut fec, batch.stamp)
                    .await
                    .map(|()| Duration::ZERO)
            };
            batch.sent = true;
            let waited = match result {
                Ok(waited) => waited,
                Err(error) => {
                    trace("send_failed", batch.identity, None);
                    return Err(error);
                }
            };
            trace("sent", batch.identity, None);
            let (epoch, frame_id, _) = batch.identity;
            let now = Instant::now();
            self.timeline
                .sent(epoch, frame_id, waited, now.duration_since(start), now);
        }
        Ok(())
    }
}

async fn send_batch(
    sink: &MediaSink,
    frames: impl Iterator<Item = MediaFrame>,
    fec: &mut Option<FecEncoder>,
    stamp: FrameStamp,
) -> Result<()> {
    for frame in frames {
        send_frame_stamped(sink, frame, fec, stamp).await?;
    }
    if let Some(encoder) = fec {
        for parity in encoder.flush()? {
            send_frame(sink, parity, &mut None).await?;
        }
    }
    Ok(())
}

async fn send_paced_batch(
    sink: &MediaSink,
    frames: impl Iterator<Item = MediaFrame>,
    fec: &mut Option<FecEncoder>,
    pacer: Option<&FramePacing>,
    wire_kbps: Option<u32>,
    stamp: FrameStamp,
) -> Result<Duration> {
    let mtu = sink.mtu();
    let mut parts = Vec::new();
    for frame in frames {
        for shard in encode_frame(frame, fec)? {
            parts.extend(frame_parts_stamped(shard, mtu, stamp)?);
        }
    }
    if let Some(encoder) = fec {
        for parity in encoder.flush()? {
            parts.extend(frame_parts(parity, mtu)?);
        }
    }
    send_parts_with_cap(sink, parts, pacer, wire_kbps).await
}
fn trace(stage: &str, (epoch, frame_id, pts_ns): (u64, u64, u64), bytes: Option<&[u8]>) {
    mss_media::diagnostics::event(
        || serde_json::json!({"stage":stage,"epoch":epoch,"frame_id":frame_id,"pts_ns":pts_ns}),
        bytes,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::output::tests::link;
    fn packet(pts_ns: u64, size: usize) -> mss_capture::CapturePacket {
        mss_capture::CapturePacket {
            recovery_after: None,
            kind: mss_capture::CaptureKind::Video,
            keyframe: false,
            pts_ns,
            payload: vec![0x57; size],
            encode_ns: None,
            capture_ns: None,
            present_to_capture_ns: None,
        }
    }
    #[tokio::test]
    async fn negotiated_adaptive_fec_changes_wire_headers_and_keeps_old_clients_fixed() -> Result<()>
    {
        for (adaptive, reed_solomon) in [(false, false), (true, false), (true, true)] {
            let link = link().await?;
            let (peer, connection) = (link.host.clone(), link.device.clone());
            let caps = crate::ClientCapabilities {
                fec: Some(true),
                fec_adaptive: adaptive.then_some(true),
                fec_rs: reed_solomon.then_some(true),
                ..Default::default()
            };
            let (enabled, variable) = super::super::fec_policy::attachment_mode(
                &caps,
                false,
                crate::CaptureClockMode::Common,
            );
            let common = crate::CaptureClockMode::Common;
            let route = MediaRoute::quic(peer)
                .with_adaptive_fec(variable)
                .with_reed_solomon(super::super::fec_policy::reed_solomon(
                    &caps, enabled, common,
                ));
            let (mut queue, receiver) = lane_with_adaptive_fec(variable, Arc::default());
            queue.push(7, packet(123, 920 * 4))?;
            drop(queue);
            let receive = async {
                let mut reassembler = Reassembler::default();
                loop {
                    let data = connection.read_datagram().await?;
                    if let Some(frame) = reassembler.push(&data, Instant::now())?
                        && frame.kind == MediaKind::Parity
                    {
                        if reed_solomon {
                            // Four originals, one parity shard.
                            assert_eq!(&frame.payload[..7], b"ARS1\x03\x00\x00");
                        } else {
                            assert_eq!(&frame.payload[..4], b"AFEC");
                            assert_eq!(frame.payload[6], 4);
                            assert_eq!(frame.payload[7], if adaptive { 4 } else { 0 });
                        }
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(3), async {
                tokio::try_join!(receiver.run(&route, enabled, None), receive)
            })
            .await??;
        }
        Ok(())
    }

    #[tokio::test]
    async fn frame_timing_uses_only_the_negotiated_header() -> Result<()> {
        for (v1, v2, capture_ns, header, host_ms, capture_ms) in [
            (None, None, Some(2_500_000), b"MGS3", None, None),
            (Some(true), None, Some(2_500_000), b"MGS4", Some(3.25), None),
            (
                Some(true),
                Some(false),
                Some(2_500_000),
                b"MGS4",
                Some(3.25),
                None,
            ),
            (
                None,
                Some(true),
                Some(2_500_000),
                b"MGS5",
                Some(3.25),
                Some(2.5),
            ),
            (Some(true), Some(true), None, b"MGS5", Some(3.25), None),
        ] {
            let link = link().await?;
            let (peer, connection) = (link.host.clone(), link.device.clone());
            let route = MediaRoute::quic(peer).with_frame_timing(&crate::ClientCapabilities {
                frame_timing: v1,
                frame_timing_v2: v2,
                ..Default::default()
            });
            let (mut queue, receiver) = lane();
            queue.frame_timing = route.frame_timing();
            let mut unit = packet(5, 100);
            unit.encode_ns = Some(3_250_000);
            unit.capture_ns = capture_ns;
            queue.push(7, unit)?;
            drop(queue);
            let receive = async {
                let mut reassembler = Reassembler::default();
                loop {
                    let data = connection.read_datagram().await?;
                    assert_eq!(&data[..4], header);
                    if reassembler.push(&data, Instant::now())?.is_some() {
                        return Ok::<_, anyhow::Error>((
                            reassembler.take_host_time_ms(),
                            reassembler.take_capture_time_ms(),
                        ));
                    }
                }
            };
            let (_, times) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::try_join!(receiver.run(&route, false, None), receive)
            })
            .await??;
            assert_eq!(times, (host_ms, capture_ms));
        }
        Ok(())
    }

    #[test]
    fn frame_timing_v2_leaves_audio_and_parity_headers_alone() -> Result<()> {
        let stamp = FrameStamp::Capture {
            host_us: None,
            capture_us: Some(2_500),
        };
        for kind in [MediaKind::Audio, MediaKind::Parity] {
            let parts = frame_parts_stamped(
                MediaFrame {
                    kind,
                    epoch: 7,
                    pts_ns: Some(5),
                    frame_id: 0,
                    payload: vec![1],
                },
                1100,
                stamp,
            )?;
            assert_eq!(&parts[0][..4], b"MGS3");
        }
        Ok(())
    }

    #[test]
    fn diagnostic_sender_trace_distinguishes_admission_from_actual_send() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime::video::tests::diagnostic_sender_child",
                "--nocapture",
            ])
            .env("MYGS_VIDEO_SENDER_FIXTURE", "1")
            .env("MYGS_VIDEO_DIAGNOSTICS", directory.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
    #[tokio::test]
    async fn diagnostic_sender_child() -> Result<()> {
        if std::env::var_os("MYGS_VIDEO_SENDER_FIXTURE").is_none() {
            return Ok(());
        }
        let link = link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let route = MediaRoute::quic(peer);
        let (mut queue, receiver) = lane();
        for id in 0..20 {
            queue.push(7, packet(123 + id, 16))?;
        }
        drop(queue);
        let receive = async {
            let mut fragments = Reassembler::default();
            let mut units = AccessUnitReassembler::default();
            let mut completed = 0;
            while completed < 8 {
                let data = connection.read_datagram().await?;
                let now = Instant::now();
                if let Some(frame) = fragments.push(&data, now)?
                    && let Some(unit) = units.push(frame, now)?
                {
                    assert_eq!(unit.frame_id, completed);
                    assert_eq!(unit.pts_ns, Some(123 + completed));
                    assert_eq!(unit.payload, vec![0x57; 16]);
                    completed += 1;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            tokio::try_join!(receiver.run(&route, false, None), receive)
        })
        .await??;
        connection.close(0u32.into(), b"synthetic evidence complete");
        let trace = mss_media::diagnostics::active().unwrap();
        trace.finish(Duration::from_secs(2));
        assert_eq!(trace.stats().rejected, 0);
        let records = std::fs::read_to_string(trace.directory().join("events.jsonl"))?;
        let rows = records
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let count = |stage: &str| rows.iter().filter(|r| r["stage"] == stage).count();
        assert_eq!(count("encoded"), 20);
        assert_eq!(count("admitted"), 8);
        assert_eq!(count("sent"), 8);
        assert_eq!(count("admission_count"), 12);
        assert_eq!(count("sender_cancelled"), 0);
        Ok(())
    }
    #[tokio::test]
    async fn queue_sheds_whole_units_with_visible_ids_and_releases_memory_on_cancel() {
        let (mut queue, mut receiver) = lane();
        // Stall the video consumer completely. Capture can continue to dispatch
        // audio while only whole video AUs are discarded at the finite bound.
        for pts in 0..20 {
            queue.push(7, packet(pts, 16)).unwrap();
        }
        assert_eq!(queue.dropped, 12);
        let mut units = AccessUnitReassembler::default();
        for id in 0..8 {
            let mut batch = receiver.receive.recv().await.unwrap();
            let frame = units
                .push(batch.frames.remove(0), Instant::now())
                .unwrap()
                .unwrap();
            assert_eq!(frame.frame_id, id);
            assert_eq!(frame.pts_ns, Some(id));
        }
        assert_eq!(queue.reserved.load(Ordering::Acquire), 0);
        queue.push(7, packet(20, 16)).unwrap();
        let mut batch = receiver.receive.recv().await.unwrap();
        let frame = units
            .push(batch.frames.remove(0), Instant::now())
            .unwrap()
            .unwrap();
        assert_eq!(
            frame.frame_id, 20,
            "receiver must detect the shed reference chain"
        );
        drop(batch);

        for pts in 21..30 {
            queue.push(7, packet(pts, 3 * 1024 * 1024)).unwrap();
        }
        assert!(queue.reserved.load(Ordering::Acquire) <= MAX_BYTES);
        assert_eq!(
            receiver.receive.len(),
            2,
            "byte bound must apply before count bound"
        );
        let reserved = queue.reserved.clone();
        drop(receiver);
        assert_eq!(
            reserved.load(Ordering::Acquire),
            0,
            "cancellation releases queued AUs"
        );
        assert!(queue.push(7, packet(30, 16)).is_err());
        assert_eq!(reserved.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn cancelling_in_flight_video_releases_active_and_queued_units() -> Result<()> {
        use std::{future::Future, task::Poll};
        let link = link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let route = MediaRoute::quic(peer);
        let (mut queue, receiver) = lane();
        for pts in 0..8 {
            queue.push(7, packet(pts, 512 * 1024))?;
        }
        let reserved = queue.reserved.clone();
        let mut sending = Box::pin(receiver.run(&route, true, None));
        std::future::poll_fn(|cx| {
            assert!(sending.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert!(reserved.load(Ordering::Acquire) > 0);
        // This is the same synchronous future drop performed by attachment's
        // stop select. No detached sender survives it, even with an active AU.
        drop(sending);
        assert_eq!(reserved.load(Ordering::Acquire), 0);
        assert!(queue.push(7, packet(8, 16)).is_err());
        connection.close(0u32.into(), b"test complete");
        Ok(())
    }
}
