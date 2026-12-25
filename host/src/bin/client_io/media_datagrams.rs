use anyhow::Result;
use mss_transport::{MediaFrame, Reassembler, UdpMediaClient, quinn};
use mygs_host::MediaUdp;
use std::time::Instant;

/// Keep reading QUIC for media fallback and controller feedback after UDP starts.
#[derive(Default)]
pub struct MediaDatagrams {
    udp: Option<UdpMediaClient>,
    quic_sequence: mss_transport::QuicMediaSequence,
    udp_active: bool,
    /// The last packet returned by `read` came from the UDP socket.
    last_udp: bool,
    /// The recurring loss period last written to the log.
    loss_period: Option<u64>,
}

impl MediaDatagrams {
    pub async fn connect(connection: &quinn::Connection, offer: Option<MediaUdp>) -> Self {
        let mut media = Self::default();
        let Some(offer) = offer else {
            return media;
        };
        let mut peer = connection.remote_address();
        peer.set_port(offer.port);
        // sealed media opens with keys from this QUIC session's TLS exporter.
        let keys = match offer.cipher {
            Some(cipher) => {
                match mss_transport::ReceiverKeys::derive(connection, cipher, offer.token) {
                    Ok(keys) => Some(keys),
                    Err(error) => {
                        // The host then waits for a sealed hello in vain and stays on QUIC.
                        mygs_library::log::line(
                            "media",
                            &format!("UDP media keys failed: {error:#}"),
                        );
                        return media;
                    }
                }
            }
            None => None,
        };
        match UdpMediaClient::connect_sealed(peer, offer.token, keys).await {
            Ok(udp) => media.udp = Some(udp),
            Err(error) => {
                mygs_library::log::line("media", &format!("UDP media setup failed: {error:#}"))
            }
        }
        media
    }

    pub fn udp(&self) -> Option<&UdpMediaClient> {
        self.udp.as_ref()
    }

    pub fn sample(
        &mut self,
        media: &mut super::SessionMedia,
        connection: &quinn::Connection,
        send_report: bool,
        collector: &mut mss_transport::StreamStats,
        now: Instant,
    ) -> Result<Option<mss_transport::StreamNetworkStats>> {
        let epoch = media.epoch();
        let repaired = media.repaired_video_frames();
        let Some(window) = &mut media.delivery else {
            return Ok(None);
        };
        let Some(report) = window.sample(now, self.udp.as_ref()) else {
            return Ok(None);
        };
        if send_report && connection.max_datagram_size().is_some() {
            window.send_report(connection, epoch, report)?;
        }
        let mut stats = collector.record(
            report,
            self.udp_active,
            self.udp.as_ref().map(UdpMediaClient::delivery_totals),
            self.quic_sequence.take(),
            repaired,
        );
        stats.kernel_drops = self.udp.as_ref().and_then(UdpMediaClient::kernel_drops);
        stats.rtt_ms = Some(connection.rtt().as_secs_f64() * 1000.0);
        if let Some(period) = stats.loss_period_secs
            && self.loss_period.replace(period) != Some(period)
        {
            mygs_library::log::line("media", &format!("loss repeats every {period} s"));
        }
        Ok(Some(stats))
    }

    /// QUIC is pinned, so its validation errors stay fatal. A UDP packet is only gated by a
    /// cleartext token and a spoofable address, so a bad one is dropped.
    pub fn accept(
        &self,
        media: &mut super::SessionMedia,
        frame: MediaFrame,
        now: Instant,
    ) -> Result<Option<super::TaggedFeedback>> {
        media.via_udp = self.last_udp;
        match media.accept(frame, now) {
            Err(_) if self.last_udp => {
                mss_media::diagnostics::event(
                    || serde_json::json!({"stage":"udp_media_invalid","reason":"validation_failed"}),
                    None,
                );
                Ok(None)
            }
            result => result,
        }
    }

    pub async fn read(
        &mut self,
        connection: &quinn::Connection,
        rx: &mut Reassembler,
    ) -> Result<(Instant, Option<MediaFrame>)> {
        // Room for the largest datagram a host may settle on.
        let mut buf = [0; mss_transport::LARGE_PACKET];
        loop {
            let quic_data;
            self.last_udp = false;
            let data = if let Some(udp) = &self.udp {
                tokio::select! {
                    data = connection.read_datagram() => {
                        quic_data = data?;
                        self.receive_quic(&quic_data)
                    }
                    data = udp.recv(&mut buf) => match data {
                        Ok(Some(len)) => { self.udp_active = true; self.last_udp = true; &buf[..len] },
                        Ok(None) => continue,
                        Err(error) => {
                            mygs_library::log::line(
                                "media",
                                &format!("UDP media receive failed: {error:#}"),
                            );
                            self.udp = None;
                            continue;
                        }
                    }
                }
            } else {
                quic_data = connection.read_datagram().await?;
                self.receive_quic(&quic_data)
            };
            let now = Instant::now();
            let frame = match rx.push(data, now) {
                Ok(frame) => frame,
                Err(_) => {
                    mss_media::diagnostics::event(
                        || serde_json::json!({"stage":"wire_invalid","reason":"datagram_validation_failed"}),
                        None,
                    );
                    None
                }
            };
            // The host sends only media over UDP; feedback and controller audio stay on QUIC.
            let frame = frame.filter(|frame| {
                !self.last_udp
                    || matches!(
                        frame.kind,
                        mss_transport::MediaKind::Video
                            | mss_transport::MediaKind::Audio
                            | mss_transport::MediaKind::Parity
                    )
            });
            return Ok((now, frame));
        }
    }
    fn receive_quic<'a>(&mut self, packet: &'a [u8]) -> &'a [u8] {
        let data = self.quic_sequence.receive(packet);
        if data.len() != packet.len() || matches!(data.get(4), Some(1 | 2 | 5)) {
            self.udp_active = false;
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use mss_transport::{MediaKind, fragment_epoch};
    use std::time::Duration;
    use tokio::{net::UdpSocket, time};

    #[tokio::test]
    async fn udp_retries_hello_and_shares_reassembly_with_quic() -> Result<()> {
        time::timeout(Duration::from_secs(5), async {
            let link = super::super::link().await?;
            let (peer, connection) = (link.host.clone(), link.device.clone());
            let udp = UdpSocket::bind("127.0.0.1:0").await?;
            let token = 42_u64;
            let mut datagrams = MediaDatagrams::connect(
                &connection,
                Some(MediaUdp {
                    port: udp.local_addr()?.port(),
                    token,
                    cipher: None,
                }),
            )
            .await;
            let mut hello = [0; 32];
            let (len, client_addr) = udp.recv_from(&mut hello).await?;
            assert_eq!(&hello[..len], &[&token.to_be_bytes()[..], b"MGSH"].concat());
            // Ignore the first hello and begin delivery over QUIC.
            let video = vec![7; 100];
            let parts = fragment_epoch(MediaKind::Video, 8, 0, &video, 1200)?;
            let mut rx = Reassembler::default();
            peer.send_datagram_wait(parts[0].clone()).await?;
            let (_, frame) = datagrams.read(&connection, &mut rx).await?;
            assert_eq!(frame.context("QUIC fallback frame missing")?.payload, video);

            let (len, retry_addr) = udp.recv_from(&mut hello).await?;
            assert_eq!(retry_addr, client_addr);
            assert_eq!(&hello[..len], &[&token.to_be_bytes()[..], b"MGSH"].concat());
            let video_parts = fragment_epoch(MediaKind::Video, 8, 1, &video, 100)?;
            assert_eq!(video_parts.len(), 2);
            let packet = [
                &token.to_be_bytes()[..],
                &0_u32.to_be_bytes(),
                &video_parts[0],
            ]
            .concat();
            udp.send_to(&packet, client_addr).await?;
            assert!(datagrams.read(&connection, &mut rx).await?.1.is_none());
            // QUIC still feeds the same reassembler once UDP is active.
            peer.send_datagram_wait(video_parts[1].clone()).await?;
            let (_, frame) = datagrams.read(&connection, &mut rx).await?;
            let frame = frame.context("combined media frame missing")?;
            assert_eq!(
                (frame.kind, frame.frame_id, frame.payload),
                (MediaKind::Video, 1, video)
            );
            // UDP is spoofable: non-media kinds are ignored and invalid media is not fatal.
            let udp_packet = |sequence: u32, part: &[u8]| {
                [&token.to_be_bytes()[..], &sequence.to_be_bytes(), part].concat()
            };
            let feedback = fragment_epoch(MediaKind::Feedback, 8, 0, b"garbage", 1200)?;
            udp.send_to(&udp_packet(1, &feedback[0]), client_addr)
                .await?;
            assert!(datagrams.read(&connection, &mut rx).await?.1.is_none());
            let untimed = fragment_epoch(MediaKind::Video, 8, 2, &[7; 100], 1200)?;
            udp.send_to(&udp_packet(2, &untimed[0]), client_addr)
                .await?;
            let (now, frame) = datagrams.read(&connection, &mut rx).await?;
            let frame = frame.context("UDP video frame missing")?;
            let strict = || crate::client_io::SessionMedia::new(8).require_source_timestamps();
            let copy = MediaFrame {
                payload: frame.payload.clone(),
                ..frame
            };
            assert!(strict().accept(copy, now).is_err());
            let mut media = strict();
            assert!(datagrams.accept(&mut media, frame, now)?.is_none());
            // The same frames over QUIC keep the strict path.
            peer.send_datagram_wait(feedback[0].clone()).await?;
            let (now, frame) = datagrams.read(&connection, &mut rx).await?;
            let frame = frame.context("QUIC feedback frame missing")?;
            assert_eq!(frame.kind, MediaKind::Feedback);
            assert!(datagrams.accept(&mut media, frame, now).is_err());
            // The hello repeats for the whole session, which keeps NAT mappings open.
            let (len, _) = time::timeout(Duration::from_millis(650), udp.recv_from(&mut hello))
                .await
                .context("the hello must keep repeating after UDP media arrives")??;
            assert_eq!(&hello[..len], &[&token.to_be_bytes()[..], b"MGSH"].concat());
            Ok(())
        })
        .await?
    }
}
