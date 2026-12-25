//! Per-attachment media transport. The negotiated route is shared by live restarts.
use super::video::FrameTiming;
use anyhow::Result;
use mss_transport::{DeliveryReport, UdpMediaServer, UdpMediaStats, bytes::Bytes, quinn};
use std::{
    net::IpAddr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::{task::JoinHandle, time::Instant};

use crate::{MediaUdp, VideoTransport};

#[derive(Clone)]
pub(crate) enum MediaSink {
    Quic(quinn::Connection, Option<Arc<AtomicU32>>),
    Udp {
        server: Arc<UdpMediaServer>,
        fallback: quinn::Connection,
        last_drop_log: Arc<Mutex<Option<Instant>>>,
    },
}

impl MediaSink {
    /// A UDP sink with `hosting.udp_batching` Auto takes whole pacing slots.
    pub(super) fn batches(&self) -> bool {
        matches!(self, Self::Udp { server, .. } if server.batching())
    }

    /// One pacing slot; only for a sink that [`Self::batches`].
    pub(super) async fn send_slot(&self, slot: &[Bytes]) -> Result<()> {
        let Self::Udp {
            server, fallback, ..
        } = self
        else {
            for datagram in slot {
                self.send(datagram.clone()).await?;
            }
            return Ok(());
        };
        if let Some(error) = fallback.close_reason() {
            return Err(error.into());
        }
        self.dropped(server.send_slot(slot).await)
    }

    // A local send failure drops that datagram and is logged at most once a second.
    fn dropped(&self, result: Result<()>) -> Result<()> {
        let (Err(error), Self::Udp { last_drop_log, .. }) = (result, self) else {
            return Ok(());
        };
        if !error.is::<std::io::Error>() {
            return Err(error);
        }
        let now = Instant::now();
        let mut last = last_drop_log.lock().unwrap();
        if last.is_none_or(|at| now.duration_since(at) >= Duration::from_secs(1)) {
            *last = Some(now);
            mygs_library::log::line("host", &format!("UDP media send dropped datagram: {error}"));
        }
        Ok(())
    }

    pub(crate) async fn send(&self, datagram: Bytes) -> Result<()> {
        match self {
            // Never silently evict an earlier shard of this (or another) AU.
            Self::Quic(peer, sequence) => {
                let packet = sequence.as_ref().map_or(datagram.clone(), |sequence| {
                    mss_transport::sequence_quic_media(
                        sequence.fetch_add(1, Ordering::Relaxed),
                        &datagram,
                    )
                });
                peer.send_datagram_wait(packet).await?;
            }
            Self::Udp {
                server, fallback, ..
            } => {
                if let Some(error) = fallback.close_reason() {
                    return Err(error.into());
                }
                self.dropped(server.send(&datagram).await)?;
            }
        }
        Ok(())
    }

    pub(super) fn packet_overhead(&self) -> usize {
        match self {
            Self::Udp { .. } => mss_transport::UDP_TOKEN_LEN,
            Self::Quic(_, sequence) => sequence
                .as_ref()
                .map_or(0, |_| mss_transport::QUIC_SEQUENCE_HEADER),
        }
    }

    /// AU shard size for this carrier: sized to the session's UDP datagrams, today's 940
    /// on QUIC.
    pub(super) fn au_shard_bytes(&self) -> usize {
        match self {
            Self::Udp { server, .. } => mss_transport::au_shard_bytes(server.packet_size()),
            Self::Quic(..) => mss_transport::AU_SHARD_BYTES,
        }
    }

    pub(crate) fn mtu(&self) -> usize {
        match self {
            Self::Quic(peer, _) => peer
                .max_datagram_size()
                .unwrap_or(0)
                .min(1200)
                .saturating_sub(self.packet_overhead()),
            Self::Udp { server, .. } => server.max_datagram(),
        }
    }
}

#[derive(Clone)]
pub(super) struct MediaRoute {
    quic: MediaSink,
    fec: Option<Arc<Mutex<super::fec_policy::AdaptiveFec>>>,
    reed_solomon: bool,
    frame_timing: FrameTiming,
    negotiation: Option<Arc<Negotiation>>,
    qos: bool,
    /// `hosting.media_port`; 0 takes a random port.
    media_port: u16,
    /// `hosting.udp_batching` is Auto.
    udp_batching: bool,
    /// The UDP datagram size the receiver takes (`max-packet-<n>`); 1200 for older ones.
    packet_size: usize,
    /// the receiver opens sealed media (on every route, cipher); None is clear.
    media_aead: Option<(bool, mss_transport::MediaCipher)>,
    /// The video units sent, for a receiver's "frames lost" message.
    sent: Arc<super::ref_invalidation::SentFrames>,
}

struct Negotiation {
    decision: Arc<OnceLock<Option<MediaSink>>>,
    health: Arc<Mutex<UdpHealth>>,
    udp_lost: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

// Delivery reports are one unreliable datagram per second; survive about four missed ones.
const UDP_LOSS_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct UdpHealth {
    report_watermark: Option<(u64, u64)>,
    zero_reports: u8,
    last_report_datagrams: u64,
    last_attempts: u64,
    last_progress: Option<Instant>,
    unacknowledged_since: Option<Instant>,
}

impl UdpHealth {
    // `datagrams` is the host's sent-datagram count when the report arrived.
    fn report(
        &mut self,
        epoch: u64,
        sequence: u64,
        report: DeliveryReport,
        datagrams: u64,
    ) -> bool {
        if self
            .report_watermark
            .is_some_and(|last| (epoch, sequence) <= last)
        {
            return false;
        }
        self.report_watermark = Some((epoch, sequence));
        let sending = datagrams > self.last_report_datagrams;
        self.last_report_datagrams = datagrams;
        match report.udp_counts() {
            Some((_, received)) if received > 0 => {
                self.unacknowledged_since = None;
                self.zero_reports = 0;
            }
            // A blackout reports (0, 0): the client counts from what it received. Nothing
            // received while the host was sending is a zero report; no counts (None) never is.
            Some((_, 0)) if sending => self.zero_reports += 1,
            _ => self.zero_reports = 0,
        }
        self.zero_reports >= 2
    }

    fn sending_without_delivery(&mut self, attempts: u64, now: Instant) -> bool {
        if attempts == self.last_attempts {
            return false;
        }
        self.last_attempts = attempts;
        if self
            .last_progress
            .replace(now)
            .is_none_or(|last| now.duration_since(last) >= UDP_LOSS_TIMEOUT)
        {
            self.unacknowledged_since = None;
        }
        now.duration_since(*self.unacknowledged_since.get_or_insert(now)) >= UDP_LOSS_TIMEOUT
    }
}

fn lose_udp(udp_lost: &AtomicBool) {
    if !udp_lost.swap(true, Ordering::AcqRel) {
        mygs_library::log::line("host", "media transport=quic fallback=udp_lost");
    }
}

impl Drop for Negotiation {
    fn drop(&mut self) {
        self.task.abort();
        select_route(&self.decision, None);
    }
}

/// Auto QoS marks only LAN routes; routers on other paths may mishandle marked packets.
/// Failure is logged, never fatal.
async fn mark_media(server: &UdpMediaServer, peer: IpAddr) {
    let class = crate::route_path::class(peer).await;
    let result = if class == crate::route_path::RouteClass::Lan {
        server
            .set_qos(mss_transport::MediaQos::Video)
            .map_or_else(|error| format!("failed: {error}"), |()| "cs5".into())
    } else {
        "off".into()
    };
    mygs_library::log::line("host", &format!("media qos={result} route={class:?}"));
}

/// seal media for a receiver that opens it, on every route when it asked for On,
/// else (Auto) only off a LAN route. A key that cannot be derived leaves media clear.
async fn seal_media(
    server: &UdpMediaServer,
    wish: Option<(bool, mss_transport::MediaCipher)>,
    peer: &quinn::Connection,
) {
    let Some((always, cipher)) = wish else {
        return;
    };
    let class = crate::route_path::class(peer.remote_address().ip()).await;
    let reason = if !always && class == crate::route_path::RouteClass::Lan {
        "lan"
    } else {
        match mss_transport::HostKeys::derive(peer, cipher, server.token()) {
            Ok(keys) => {
                server.encrypt(keys);
                if always { "on" } else { "route" }
            }
            Err(error) => {
                mygs_library::log::line("host", &format!("media keys unavailable: {error:#}"));
                "no_keys"
            }
        }
    };
    mygs_library::log::line(
        "host",
        &format!(
            "media encryption={} route={class:?} reason={reason}",
            server
                .cipher()
                .map_or("off", mss_transport::MediaCipher::name)
        ),
    );
}

/// a smaller size applies at once; a larger one only on a LAN route and only after
/// the receiver confirmed a probe of that size arrived. Otherwise datagrams stay 1200.
async fn settle_packet_size(server: &UdpMediaServer, wanted: usize, peer: IpAddr) {
    use mss_transport::STANDARD_PACKET;
    if wanted == STANDARD_PACKET {
        return;
    }
    let result = if wanted < STANDARD_PACKET {
        "explicit"
    } else if crate::route_path::class(peer).await != crate::route_path::RouteClass::Lan {
        "route"
    } else if server
        .confirm_packet_size(wanted, Duration::from_secs(1))
        .await
    {
        "confirmed"
    } else {
        "unconfirmed"
    };
    if matches!(result, "explicit" | "confirmed") {
        server.set_packet_size(wanted);
    }
    mygs_library::log::line(
        "host",
        &format!(
            "media packet_size={} wanted={wanted} reason={result}",
            server.packet_size()
        ),
    );
}

/// No hello in the negotiate window: most often a firewall on the media port. Receivers
/// that know the notice say so; older ones drop it as a stale-epoch frame.
async fn report_udp_blocked(quic: &MediaSink, port: u16) {
    mygs_library::log::line(
        "host",
        &format!(
            "media notice={} port={port}",
            mss_transport::UDP_BLOCKED_CODE
        ),
    );
    // Datagrams can be lost; the receiver shows the notice once.
    for id in 0..3 {
        if let Ok(notice) = mss_transport::udp_blocked_notice(id) {
            let _ = quic.send(notice).await;
        }
    }
}

fn log_transport(udp: bool, fallback: bool) {
    let transport = if udp { "udp" } else { "quic" };
    mygs_library::log::line(
        "host",
        &format!("media transport={transport} fallback={fallback}"),
    );
}

fn select_route(decision: &OnceLock<Option<MediaSink>>, sink: Option<MediaSink>) {
    decision.get_or_init(|| {
        log_transport(sink.is_some(), sink.is_none());
        sink
    });
}

impl MediaRoute {
    pub(super) fn quic(peer: quinn::Connection) -> Self {
        Self {
            quic: MediaSink::Quic(peer, None),
            fec: None,
            reed_solomon: false,
            frame_timing: FrameTiming::Off,
            negotiation: None,
            qos: false,
            media_port: 0,
            udp_batching: false,
            packet_size: mss_transport::STANDARD_PACKET,
            media_aead: None,
            sent: Arc::default(),
        }
    }

    pub(super) fn sent_frames(&self) -> &super::ref_invalidation::SentFrames {
        &self.sent
    }

    /// Remembers a video unit about to be sent. A recovery point after reference
    /// invalidation is named to the receiver over QUIC, since UDP carries only media.
    pub(super) fn video_unit(
        &self,
        epoch: u64,
        id: u64,
        packet: &mss_capture::CapturePacket,
    ) -> Result<()> {
        self.sent.record(id, packet.pts_ns);
        if let Some(after) = packet.recovery_after
            && let Some(first) = self.sent.first_after(after)
            && let Some(mtu) = self.peer().max_datagram_size()
        {
            let payload = mss_transport::encode_frames_lost(first, id);
            for part in mss_transport::fragment_epoch(
                mss_transport::MediaKind::Control,
                epoch,
                id,
                &payload,
                mtu.min(1200),
            )? {
                // Best effort: a receiver that misses it reports the loss again.
                let _ = self.peer().send_datagram(part);
            }
        }
        Ok(())
    }

    pub(super) fn with_packet_size(mut self, size: usize) -> Self {
        self.packet_size = size;
        self
    }

    pub(super) fn with_media_aead(
        mut self,
        wish: Option<(bool, mss_transport::MediaCipher)>,
    ) -> Self {
        self.media_aead = wish;
        self
    }

    /// AU shard size for the carrier media goes on now.
    pub(super) fn au_shard_bytes(&self) -> usize {
        self.current().au_shard_bytes()
    }

    pub(super) fn with_media_port(mut self, port: u16) -> Self {
        self.media_port = port;
        self
    }

    pub(super) fn with_udp_batching(mut self, on: bool) -> Self {
        self.udp_batching = on;
        self
    }

    /// Mark the UDP media socket for QoS when the route is a home network.
    pub(super) fn with_qos(mut self, auto: bool) -> Self {
        self.qos = auto;
        self
    }

    pub(super) fn with_media_sequence(mut self, enabled: bool) -> Self {
        if let MediaSink::Quic(_, sequence) = &mut self.quic {
            *sequence = enabled.then(Arc::default);
        }
        self
    }

    pub(super) fn with_adaptive_fec(mut self, adaptive: bool) -> Self {
        self.fec = adaptive.then(Arc::default);
        self
    }

    pub(super) fn with_reed_solomon(mut self, reed_solomon: bool) -> Self {
        self.reed_solomon = reed_solomon;
        self
    }

    /// Stamp video data using the newest timing format the receiver asked for.
    pub(super) fn with_frame_timing(mut self, capabilities: &crate::ClientCapabilities) -> Self {
        self.frame_timing = FrameTiming::for_receiver(capabilities);
        self
    }

    pub(super) fn frame_timing(&self) -> FrameTiming {
        self.frame_timing
    }

    pub(super) fn reed_solomon(&self) -> bool {
        self.reed_solomon
    }

    pub(super) fn adaptive_fec(&self) -> bool {
        self.fec.is_some()
    }

    pub(super) fn fec_width(&self, keyframe: bool) -> Option<usize> {
        self.fec
            .as_ref()
            .map(|fec| fec.lock().unwrap().width(keyframe))
    }

    pub(super) async fn negotiate(
        &mut self,
        listener_ip: IpAddr,
        transport: VideoTransport,
    ) -> Option<MediaUdp> {
        if transport == VideoTransport::Quic {
            log_transport(false, false);
            return None;
        }

        let peer = self.peer();
        let peer_addr = peer.remote_address();
        // The address alone settles a home or VPN peer; only a public one asks the route.
        let class = match crate::route_path::classify(peer_addr.ip(), "") {
            crate::route_path::RouteClass::Internet if self.media_aead.is_none() => {
                crate::route_path::class(peer_addr.ip()).await
            }
            class => class,
        };
        if !crate::route_path::clear_udp_allowed(self.media_aead.is_some(), class) {
            mygs_library::log::line(
                "host",
                "media stays on QUIC: clear receiver, internet route",
            );
            log_transport(false, false);
            return None;
        }
        let ip = peer.local_ip().unwrap_or(listener_ip).to_canonical();
        let local = mss_transport::media_local(ip, peer_addr, self.media_port);
        let server = match UdpMediaServer::bind_port(local, peer_addr.ip()).await {
            Ok(server) => {
                server.set_batching(self.udp_batching);
                Arc::new(server)
            }
            Err(error) => {
                mygs_library::log::line(
                    "host",
                    &format!("UDP media socket setup failed: {error:#}"),
                );
                log_transport(false, true);
                return None;
            }
        };
        seal_media(&server, self.media_aead, peer).await;
        let offer = MediaUdp {
            port: server.port(),
            token: server.token(),
            cipher: server.cipher(),
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let decision = Arc::new(OnceLock::new());
        let task_decision = decision.clone();
        let fallback = peer.clone();
        let health = Arc::new(Mutex::new(UdpHealth::default()));
        let task_health = health.clone();
        let udp_lost = Arc::new(AtomicBool::new(false));
        let task_udp_lost = udp_lost.clone();
        let qos = self.qos;
        let packet_size = self.packet_size;
        let quic = self.quic.clone();
        let task = tokio::spawn(async move {
            if qos {
                mark_media(&server, peer_addr.ip()).await;
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            let selected = match server.wait_for_client(wait).await {
                Ok(Some(_)) if Instant::now() < deadline => Some(MediaSink::Udp {
                    server: server.clone(),
                    fallback: fallback.clone(),
                    last_drop_log: Arc::default(),
                }),
                Ok(_) => {
                    report_udp_blocked(&quic, server.port()).await;
                    None
                }
                Err(error) => {
                    mygs_library::log::line("host", &format!("UDP media hello failed: {error:#}"));
                    None
                }
            };
            let using_udp = selected.is_some();
            if using_udp {
                // Before UDP carries media, so its first frames already use the settled size.
                settle_packet_size(&server, packet_size, peer_addr.ip()).await;
            }
            select_route(&task_decision, selected);
            if !using_udp {
                return;
            }
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            while !task_udp_lost.load(Ordering::Acquire) {
                tick.tick().await;
                if fallback.remote_address() != peer_addr
                    || task_health
                        .lock()
                        .unwrap()
                        .sending_without_delivery(server.stats().datagrams, Instant::now())
                {
                    lose_udp(&task_udp_lost);
                    break;
                }
            }
        });
        self.negotiation = Some(Arc::new(Negotiation {
            decision,
            health,
            udp_lost,
            task,
        }));
        Some(offer)
    }

    pub(super) fn current(&self) -> &MediaSink {
        self.negotiation
            .as_ref()
            .filter(|negotiation| !negotiation.udp_lost.load(Ordering::Acquire))
            .and_then(|negotiation| negotiation.decision.get())
            .and_then(Option::as_ref)
            .unwrap_or(&self.quic)
    }

    pub(super) fn receive_delivery_report(
        &self,
        epoch: u64,
        sequence: u64,
        report: DeliveryReport,
    ) {
        let udp_stats = self.udp_stats();
        let udp = udp_stats.is_some();
        if let Some(fec) = &self.fec {
            fec.lock().unwrap().report(
                epoch,
                sequence,
                Instant::now().into_std(),
                report,
                self.peer().stats(),
                udp,
            );
        }
        if let Some(stats) = udp_stats
            && let Some(negotiation) = &self.negotiation
            && negotiation
                .health
                .lock()
                .unwrap()
                .report(epoch, sequence, report, stats.datagrams)
        {
            lose_udp(&negotiation.udp_lost);
        }
    }

    pub(super) fn peer(&self) -> &quinn::Connection {
        let MediaSink::Quic(peer, _) = &self.quic else {
            unreachable!("initial media route is always QUIC");
        };
        peer
    }

    /// Short, paced measurement for a lane that is sending no video. UDP uses the
    /// receiver's existing MTU confirms. QUIC uses ignored control payloads and the
    /// connection's forward loss counters. Neither enters the audio or video decoder.
    pub(super) async fn probe_rate(&self, epoch: u64, wire_kbps: u32) -> Option<u32> {
        const SLOT: Duration = Duration::from_millis(5);
        const SLOTS: u32 = 40;
        let sink = self.current();
        let peer = self.peer();
        let before = peer.stats();
        let (size, confirmed) = match sink {
            MediaSink::Udp { server, .. } => (server.packet_size(), server.confirmed_probe_bytes()),
            MediaSink::Quic(..) => (sink.mtu().saturating_sub(64), 0),
        };
        let bytes = u64::try_from(size).ok().filter(|&size| size >= 512)?;
        let mut sent = 0u64;
        let mut credit = 0u64;
        let mut tick = tokio::time::interval(SLOT);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let start = Instant::now();
        for _ in 0..SLOTS {
            tick.tick().await;
            if start.elapsed() > SLOT * (SLOTS + 2) {
                break;
            }
            credit += u64::from(wire_kbps) * 5;
            while credit >= bytes * 8 {
                credit -= bytes * 8;
                match sink {
                    MediaSink::Udp { server, .. } => server.send_rate_probe().await.ok()?,
                    MediaSink::Quic(..) => {
                        // Payload tag zero has no defined host-to-receiver meaning.
                        let payload = vec![0; size];
                        let mut parts = mss_transport::fragment_epoch(
                            mss_transport::MediaKind::Control,
                            epoch,
                            (1 << 62) + sent / bytes,
                            &payload,
                            sink.mtu(),
                        )
                        .ok()?;
                        if parts.len() != 1 || peer.datagram_send_buffer_space() < size + 64 {
                            continue;
                        }
                        peer.send_datagram(parts.pop()?).ok()?;
                    }
                }
                sent += bytes;
            }
        }
        if sent == 0 {
            return None;
        }
        let elapsed_ms = (SLOT * SLOTS).as_millis() as u64;
        tokio::time::sleep(
            (peer.rtt() * 3).clamp(Duration::from_millis(35), Duration::from_millis(350)),
        )
        .await;
        // A fallback during the trial does not measure either path.
        if !std::ptr::eq(sink, self.current()) {
            return None;
        }
        let delivered = match sink {
            MediaSink::Udp { server, .. } => server
                .confirmed_probe_bytes()
                .saturating_sub(confirmed)
                .min(sent),
            MediaSink::Quic(..) => {
                let after = peer.stats();
                if after.frame_rx.acks == before.frame_rx.acks
                    || after.path.rtt
                        > before.path.rtt + Duration::from_millis(25).max(before.path.rtt / 2)
                {
                    return None;
                }
                let datagrams = after
                    .frame_tx
                    .datagram
                    .saturating_sub(before.frame_tx.datagram);
                (datagrams * bytes)
                    .min(sent)
                    .saturating_sub(after.path.lost_bytes.saturating_sub(before.path.lost_bytes))
            }
        };
        Some((delivered * 8 / elapsed_ms) as u32)
    }

    pub(super) fn udp_stats(&self) -> Option<UdpMediaStats> {
        match self.current() {
            MediaSink::Quic(..) => None,
            MediaSink::Udp { server, .. } => Some(server.stats()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::output::tests::link;
    use anyhow::Context;
    use mss_transport::{MediaKind, Reassembler, UDP_TOKEN_LEN, UdpMediaClient, fragment_epoch};

    #[test]
    fn watchdog_requires_five_seconds_of_sending_without_udp_delivery() {
        let mut health = UdpHealth::default();
        let start = Instant::now();
        assert!(!health.sending_without_delivery(0, start));
        assert!(!health.sending_without_delivery(1, start));
        assert!(!health.sending_without_delivery(2, start + Duration::from_secs(1)));
        assert!(!health.report(
            7,
            1,
            DeliveryReport {
                udp_expected: Some(1),
                udp_received: Some(1),
                ..Default::default()
            },
            2
        ));
        assert!(!health.sending_without_delivery(3, start + Duration::from_millis(4500)));
        assert!(!health.sending_without_delivery(4, start + Duration::from_secs(6)));
        assert!(health.sending_without_delivery(5, start + Duration::from_millis(9500)));
    }

    #[test]
    fn empty_reports_count_only_while_the_host_is_sending() {
        let empty = DeliveryReport {
            udp_expected: Some(0),
            udp_received: Some(0),
            ..Default::default()
        };
        let mut health = UdpHealth::default();
        assert!(!health.report(7, 1, empty, 10));
        assert!(health.report(7, 2, empty, 20), "blackout while sending");

        let mut health = UdpHealth::default();
        assert!(!health.report(7, 1, empty, 10));
        assert!(!health.report(7, 2, empty, 10), "nothing was sent");
        assert!(!health.report(7, 3, empty, 10));

        // No UDP counts (an overloaded window or an older client) is never a zero report.
        let mut health = UdpHealth::default();
        assert!(!health.report(7, 1, empty, 10));
        assert!(!health.report(7, 2, DeliveryReport::default(), 20));
        assert!(!health.report(7, 3, empty, 30));
    }

    #[tokio::test]
    async fn a_suspended_lane_can_measure_recovery_over_udp_and_quic() -> Result<()> {
        for transport in [VideoTransport::Udp, VideoTransport::Quic] {
            let link = link().await?;
            let connection = link.device.clone();
            let mut route = MediaRoute::quic(link.host.clone());
            let offer = route
                .negotiate(link.server.local_addr()?.ip(), transport)
                .await;
            let (reader, count) = if let Some(offer) = offer {
                let udp = UdpMediaClient::connect(
                    (connection.remote_address().ip(), offer.port).into(),
                    offer.token,
                )
                .await?;
                let reader = tokio::spawn(async move {
                    let mut buffer = [0; mss_transport::LARGE_PACKET];
                    // MGSP gets acknowledged by recv without reaching the media parser.
                    loop {
                        assert!(udp.recv(&mut buffer).await?.is_none());
                    }
                    #[allow(unreachable_code)]
                    Ok::<_, anyhow::Error>(())
                });
                tokio::time::timeout(Duration::from_secs(2), async {
                    while route.udp_stats().is_none() {
                        tokio::task::yield_now().await;
                    }
                })
                .await?;
                (reader, None)
            } else {
                let count = Arc::new(AtomicU32::new(0));
                let received = count.clone();
                let reader = tokio::spawn(async move {
                    let mut frames = Reassembler::default();
                    while let Ok(data) = connection.read_datagram().await {
                        if let Some(frame) = frames.push(&data, Instant::now().into_std())? {
                            assert_eq!(frame.kind, MediaKind::Control);
                            assert_eq!(frame.payload[0], 0);
                            received.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Ok::<_, anyhow::Error>(())
                });
                (reader, Some(count))
            };
            let measured = route
                .probe_rate(7, 4000)
                .await
                .context("missing probe result")?;
            assert!(
                (3600..=4000).contains(&measured),
                "{transport:?}: {measured}"
            );
            if let Some(count) = count {
                assert!(count.load(Ordering::Relaxed) >= 80);
            } else {
                assert_eq!(route.udp_stats().unwrap().datagrams, 0);
            }
            reader.abort();
            eprintln!(
                "{transport:?} loopback recovery probe: offered 4000 kbps, measured {measured} kbps"
            );
        }
        Ok(())
    }

    /// an old receiver keeps 1200, a confirming one on a LAN route gets the size it
    /// asked for, one that never confirms stays on 1200, and a smaller size applies at once.
    #[tokio::test]
    async fn packet_size_follows_the_receiver_and_its_confirmation() -> Result<()> {
        use mss_transport::{AU_SHARD_BYTES, LARGE_PACKET, STANDARD_PACKET};
        for (wanted, confirms, expected) in [
            (STANDARD_PACKET, true, STANDARD_PACKET),
            (LARGE_PACKET, true, LARGE_PACKET),
            (LARGE_PACKET, false, STANDARD_PACKET),
            (1000, false, 1000),
        ] {
            let link = link().await?;
            let connection = link.device.clone();
            let mut route = MediaRoute::quic(link.host.clone()).with_packet_size(wanted);
            assert_eq!(route.au_shard_bytes(), AU_SHARD_BYTES);
            let offer = route
                .negotiate(link.server.local_addr()?.ip(), VideoTransport::Udp)
                .await
                .context("missing UDP offer")?;
            let host = (connection.remote_address().ip(), offer.port).into();
            let receiver = if confirms {
                let udp = Arc::new(UdpMediaClient::connect(host, offer.token).await?);
                let reader = udp.clone();
                Some(tokio::spawn(async move {
                    let mut buf = [0; LARGE_PACKET];
                    while reader.recv(&mut buf).await.is_ok() {}
                }))
            } else {
                // An older receiver: hellos only, probes go unanswered.
                let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
                let mut hello = offer.token.to_be_bytes().to_vec();
                hello.extend(b"MGSH");
                socket.send_to(&hello, host).await?;
                drop(socket);
                None
            };
            tokio::time::timeout(Duration::from_secs(3), async {
                while route.udp_stats().is_none() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            assert_eq!(route.current().mtu(), expected - UDP_TOKEN_LEN, "{wanted}");
            assert_eq!(
                route.au_shard_bytes(),
                mss_transport::au_shard_bytes(expected),
                "{wanted}"
            );
            if let Some(receiver) = receiver {
                receiver.abort();
            }
        }
        Ok(())
    }

    /// On seals even a LAN route and the receiver opens it with keys from its own
    /// side of the QUIC session; Auto on a LAN route and an older receiver stay clear.
    #[tokio::test]
    async fn media_is_sealed_only_when_the_receiver_and_the_route_call_for_it() -> Result<()> {
        use mss_transport::{MediaCipher, ReceiverKeys};
        let cipher = MediaCipher::pick(&[]);
        for (wish, sealed) in [
            (Some((true, cipher)), true),
            (Some((false, cipher)), false),
            (None, false),
        ] {
            let link = link().await?;
            let connection = link.device.clone();
            let mut route = MediaRoute::quic(link.host.clone()).with_media_aead(wish);
            let offer = route
                .negotiate(link.server.local_addr()?.ip(), VideoTransport::Udp)
                .await
                .context("missing UDP offer")?;
            assert_eq!(offer.cipher.is_some(), sealed, "{wish:?}");
            let json = serde_json::to_value(offer)?;
            assert_eq!(json.get("cipher").is_some(), sealed);
            let keys = offer
                .cipher
                .map(|cipher| ReceiverKeys::derive(&connection, cipher, offer.token))
                .transpose()?;
            let udp = UdpMediaClient::connect_sealed(
                (connection.remote_address().ip(), offer.port).into(),
                offer.token,
                keys,
            )
            .await?;
            tokio::time::timeout(Duration::from_secs(3), async {
                while route.udp_stats().is_none() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            let tag = if sealed {
                mss_transport::MEDIA_TAG_LEN
            } else {
                0
            };
            assert_eq!(route.current().mtu(), 1200 - UDP_TOKEN_LEN - tag);
            let packet = fragment_epoch(MediaKind::Video, 7, 0, b"sealed?", route.current().mtu())?
                .remove(0);
            route.current().send(packet).await?;
            let mut buf = [0; 1200];
            let len = tokio::time::timeout(Duration::from_secs(1), udp.recv(&mut buf))
                .await??
                .context("missing UDP video")?;
            let mut rx = Reassembler::default();
            assert_eq!(
                rx.push(&buf[..len], std::time::Instant::now())?
                    .unwrap()
                    .payload,
                b"sealed?"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn two_zero_received_reports_fall_back_and_deliver_over_quic() -> Result<()> {
        let link = link().await?;
        let connection = link.device.clone();
        let mut route = MediaRoute::quic(link.host.clone());
        let offer = route
            .negotiate(link.server.local_addr()?.ip(), VideoTransport::Udp)
            .await
            .context("missing UDP offer")?;
        let udp = UdpMediaClient::connect(
            (connection.remote_address().ip(), offer.port).into(),
            offer.token,
        )
        .await?;
        tokio::time::timeout(Duration::from_secs(1), async {
            while route.udp_stats().is_none() {
                tokio::task::yield_now().await;
            }
            let mut rx = Reassembler::default();
            let mut buf = [0; 1200];
            let packet =
                fragment_epoch(MediaKind::Video, 7, 0, b"UDP", route.current().mtu())?.remove(0);
            route.current().send(packet).await?;
            let len = udp.recv(&mut buf).await?.context("missing UDP video")?;
            assert_eq!(
                rx.push(&buf[..len], std::time::Instant::now())?
                    .unwrap()
                    .payload,
                b"UDP"
            );
            // What a client that received nothing reports.
            let zero = DeliveryReport {
                udp_expected: Some(0),
                udp_received: Some(0),
                ..Default::default()
            };
            route.receive_delivery_report(7, 1, zero);
            route.receive_delivery_report(7, 1, zero);
            assert!(
                route.udp_stats().is_some(),
                "duplicate report advanced the streak"
            );
            let packet =
                fragment_epoch(MediaKind::Video, 7, 1, b"LOST", route.current().mtu())?.remove(0);
            route.current().send(packet).await?;
            route.receive_delivery_report(7, 2, zero);
            assert!(route.udp_stats().is_none());
            let packet =
                fragment_epoch(MediaKind::Video, 7, 1, b"QUIC", route.current().mtu())?.remove(0);
            route.current().send(packet).await?;
            let data = connection.read_datagram().await?;
            assert_eq!(
                rx.push(&data, std::time::Instant::now())?.unwrap().payload,
                b"QUIC"
            );
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        Ok(())
    }
}
