//! Fan-out of the screen's packets to extra viewers, without capture hardware.
use super::*;
use crate::runtime::output::tests::link;

fn video(pts_ns: u64, keyframe: bool) -> mss_capture::CapturePacket {
    mss_capture::CapturePacket {
        kind: mss_capture::CaptureKind::Video,
        pts_ns,
        keyframe,
        recovery_after: None,
        payload: vec![0x57; 600],
        encode_ns: None,
        capture_ns: None,
        present_to_capture_ns: None,
    }
}

/// A lane with a real sender, as `RunningGame::watch` builds it.
fn sending_lane(hub: &Hub, connection: usize, peer: quinn::Connection) {
    let packets = hub.add(connection, true, false);
    let route = MediaRoute::quic(peer);
    let lane_route = route.clone();
    let task = tokio::spawn(async move {
        let _ = send_clocked_packets(
            packets,
            &lane_route,
            7,
            mss_audio::AudioCodec::RawPcm,
            Default::default(),
            Default::default(),
            true,
            Some(false),
            None,
            Arc::default(),
        )
        .await;
    });
    hub.set_sender(
        connection,
        Sender {
            rate: bitrate::Lane {
                route,
                feedback: Default::default(),
                audio_kbps: 0,
                fec_enabled: true,
            },
            task,
        },
    );
}

#[tokio::test]
async fn a_slow_viewer_does_not_stall_the_other() -> Result<()> {
    let link = link().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let hub = Hub::default();
    // Viewer 1 never reads its lane; viewer 2 sends for real.
    let mut slow = hub.add(1, true, false);
    sending_lane(&hub, 2, peer);
    assert_eq!(hub.len(), 2);
    let joined = Instant::now();
    // Both joined: a keyframe is asked once, and nothing is sent before it arrives.
    assert!(hub.offer(&video(0, false), joined));
    assert!(!hub.offer(&video(1, false), joined));
    assert!(slow.try_recv().is_err());
    let now = joined + KEYFRAME_RETRY;

    let mut fragments = Reassembler::default();
    let mut fec = FecDecoder::default();
    let mut units = AccessUnitReassembler::default();
    let mut received = 0u64;
    let mut asked = 0;
    // 400 frames, more than a lane holds: the slow lane overflows on the way, and every
    // frame still reaches the other viewer as it is offered.
    for pts in 100..500u64 {
        // `offer` never waits, whatever the slow lane does.
        asked += usize::from(hub.offer(&video(pts, pts == 100), now));
        tokio::time::timeout(Duration::from_secs(5), async {
            while received <= pts - 100 {
                let packet = connection.read_datagram().await?;
                let at = Instant::now();
                if let Some(frame) = fragments.push(&packet, at)? {
                    for frame in fec.push(frame, at)? {
                        if frame.kind == MediaKind::Video
                            && let Some(unit) = units.push(frame, at)?
                        {
                            assert_eq!(unit.frame_id, received);
                            assert_eq!(unit.pts_ns, Some(100 + received));
                            received += 1;
                        }
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
    }
    // The slow lane filled once and asked for the keyframe it now needs.
    assert_eq!(asked, 1);
    let mut held = 0;
    while slow.try_recv().is_ok() {
        held += 1;
    }
    assert_eq!(held, BACKLOG);
    // It stays dry until a keyframe, then follows again.
    assert!(!hub.offer(&video(900, false), now));
    assert!(slow.try_recv().is_err());
    assert!(hub.offer(&video(901, false), now + KEYFRAME_RETRY));
    assert!(!hub.offer(&video(902, true), now + KEYFRAME_RETRY));
    assert_eq!(slow.try_recv().map(|p| p.pts_ns).ok(), Some(902));
    Ok(())
}

#[tokio::test]
async fn the_screens_packets_pass_the_tee_unchanged_and_a_new_viewer_gets_an_idr() -> Result<()> {
    let hub = Hub::default();
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let mut tee = Tee {
        source: std::collections::VecDeque::from([
            video(1, false),
            video(2, true),
            video(3, false),
        ]),
        hub: hub.clone(),
        replay_pending: false,
        keyframe: || {
            asked.fetch_add(1, Ordering::Relaxed);
        },
    };
    // Nobody watches: nothing is asked.
    assert_eq!(tee.next().await?.pts_ns, 1);
    assert_eq!(asked.load(Ordering::Relaxed), 0);
    let mut viewer = hub.add(9, true, false);
    assert_eq!(tee.next().await?.pts_ns, 2);
    assert_eq!(tee.next().await?.pts_ns, 3);
    // It joined on the keyframe that came anyway: the lane starts there.
    assert_eq!(viewer.try_recv().map(|p| p.pts_ns).ok(), Some(2));
    assert_eq!(viewer.try_recv().map(|p| p.pts_ns).ok(), Some(3));
    drop(tee);
    assert_eq!(asked.load(Ordering::Relaxed), 0);
    // A viewer joining between keyframes asks for one.
    let _late = hub.add(10, true, false);
    assert!(hub.offer(&video(4, false), Instant::now()));
    Ok(())
}

#[test]
fn a_lane_that_stays_full_gets_one_idr_per_retry() {
    let hub = Hub::default();
    // The viewer's sender is stalled: nothing leaves its lane.
    let _stalled = hub.add(1, true, false);
    let start = Instant::now();
    assert!(!hub.offer(&video(0, true), start));
    for pts in 1..BACKLOG as u64 {
        assert!(!hub.offer(&video(pts, false), start));
    }
    // Three seconds of 60 fps in which the encoder answers every ask with an IDR at the
    // next frame, and each of those finds the lane still full.
    let (mut asks, mut keyframe) = (0, false);
    for frame in 0..180u32 {
        let now = start + Duration::from_millis(1) + Duration::from_secs(3) * frame / 180;
        keyframe = hub.offer(&video(1000 + u64::from(frame), keyframe), now);
        asks += u32::from(keyframe);
    }
    assert_eq!(asks, 3);
}

#[test]
fn a_viewers_own_keyframe_requests_share_its_lanes_limit() {
    let hub = Hub::default();
    let mut viewer = hub.add(1, true, false);
    let start = Instant::now();
    // The lane asked on joining: the viewer's request for the same keyframe adds none.
    assert!(hub.offer(&video(0, false), start));
    assert!(!hub.keyframe_due(1, start + Duration::from_millis(100)));
    assert!(!hub.offer(&video(1, true), start + Duration::from_millis(120)));
    assert_eq!(viewer.try_recv().map(|p| p.pts_ns).ok(), Some(1));
    // A lossy viewer repeating its request every 100 ms gets one IDR per retry.
    let granted = (2..=30u32)
        .filter(|tick| hub.keyframe_due(1, start + Duration::from_millis(100) * *tick))
        .count();
    assert_eq!(granted, 3);
    // Not a viewer: nothing to grant.
    assert!(!hub.keyframe_due(2, start + Duration::from_secs(60)));
}

#[tokio::test]
async fn viewers_end_when_the_screen_leaves() -> Result<()> {
    let link = link().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let hub = Hub::default();
    sending_lane(&hub, 2, peer);
    let mut bare = hub.add(3, true, false);
    assert!(hub.contains(2) && hub.contains(3));
    // What `detach_media` does when the screen leaves or streams anew.
    hub.clear();
    assert_eq!(hub.len(), 0);
    assert!(!hub.offer(&video(1, true), Instant::now()));
    assert!(PacketSource::next(&mut bare).await.is_err());
    let closed = tokio::time::timeout(Duration::from_secs(5), connection.closed()).await?;
    match closed {
        quinn::ConnectionError::ApplicationClosed(close) => {
            // A detach or a restart is no failure: connection-ended, which keeps the old
            // connection-lost words, never a reason whose advice would be wrong. The old
            // text stays for older receivers.
            assert_eq!(&close.reason[..], ENDED);
            assert_eq!(
                mss_transport::CloseReason::from_close(
                    close.error_code.into_inner(),
                    &close.reason
                ),
                Some(mss_transport::CloseReason::ConnectionEnded)
            );
            assert_eq!(
                mss_transport::CloseReason::from_close(0, &close.reason),
                None
            );
        }
        other => panic!("unexpected close: {other}"),
    }
    Ok(())
}

#[test]
fn a_viewer_must_decode_the_screens_format() {
    use crate::receiver_caps::DecoderReport;
    use mss_audio::AudioCodec;
    let screen = VideoConfig {
        width: 2560,
        height: 1440,
        fps: 60,
        codec: VideoCodec::Hevc,
        ..VideoConfig::default()
    };
    let report = |codec, ten_bit, max_width, max_height, max_fps| DecoderReport {
        codec,
        ten_bit,
        max_width: Some(max_width),
        max_height: Some(max_height),
        max_fps: Some(max_fps),
        hardware: Some(true),
    };
    let capable = crate::ClientCapabilities {
        codecs: vec![VideoCodec::Hevc, VideoCodec::H264],
        audio_codecs: vec![AudioCodec::Opus, AudioCodec::RawPcm],
        ..Default::default()
    };
    // The defaults ask for 1920x1080: the viewer fits the larger picture with bars.
    assert!(accepts(&capable, &screen, AudioCodec::Opus, None));
    // Another wanted size, rate or codec does not matter.
    let wants_other = crate::ClientCapabilities {
        max_width: 1280,
        max_height: 720,
        max_fps: 30,
        target_resolution: true,
        preferred_codec: Some(VideoCodec::H264),
        ..capable.clone()
    };
    assert!(accepts(&wants_other, &screen, AudioCodec::Opus, None));
    // No decoder for the codec, or a reported decoder too small or too slow: refused.
    let h264_only = crate::ClientCapabilities {
        codecs: vec![VideoCodec::H264],
        ..capable.clone()
    };
    assert!(!accepts(&h264_only, &screen, AudioCodec::Opus, None));
    let reported = |r: DecoderReport| crate::ClientCapabilities {
        decoders: Some(vec![r, report(VideoCodec::H264, false, 3840, 2160, 60)]),
        ..capable.clone()
    };
    let hevc = |w, h, f| reported(report(VideoCodec::Hevc, false, w, h, f));
    assert!(accepts(
        &hevc(3840, 2160, 60),
        &screen,
        AudioCodec::Opus,
        None
    ));
    assert!(!accepts(
        &hevc(1920, 1080, 60),
        &screen,
        AudioCodec::Opus,
        None
    ));
    assert!(!accepts(
        &hevc(2560, 1440, 30),
        &screen,
        AudioCodec::Opus,
        None
    ));
    // HDR needs a receiver that shows HDR and, when it reports, a ten-bit decoder.
    let hdr_screen = VideoConfig {
        hdr: true,
        ..screen.clone()
    };
    assert!(!accepts(&capable, &hdr_screen, AudioCodec::Opus, None));
    let hdr = crate::ClientCapabilities {
        hdr: true,
        ..capable.clone()
    };
    assert!(accepts(&hdr, &hdr_screen, AudioCodec::Opus, None));
    let hdr_eight_bit_only = crate::ClientCapabilities {
        hdr: true,
        ..hevc(3840, 2160, 60)
    };
    assert!(!accepts(
        &hdr_eight_bit_only,
        &hdr_screen,
        AudioCodec::Opus,
        None
    ));
    let hdr_ten_bit = crate::ClientCapabilities {
        hdr: true,
        ..reported(report(VideoCodec::Hevc, true, 3840, 2160, 60))
    };
    assert!(accepts(&hdr_ten_bit, &hdr_screen, AudioCodec::Opus, None));
    // Ten-bit SDR on an SDR-only receiver without a report: refused.
    let ten_bit_screen = VideoConfig {
        ten_bit: true,
        ..screen.clone()
    };
    assert!(!accepts(&capable, &ten_bit_screen, AudioCodec::Opus, None));
    // 4:4:4 only for a receiver that lists it for the codec.
    let chroma_screen = VideoConfig {
        chroma_444: true,
        ..screen.clone()
    };
    assert!(!accepts(&capable, &chroma_screen, AudioCodec::Opus, None));
    let chroma = crate::ClientCapabilities {
        receiver_capabilities: vec![crate::receiver_caps::chroma_444_entry(VideoCodec::Hevc)],
        ..capable.clone()
    };
    assert!(accepts(&chroma, &chroma_screen, AudioCodec::Opus, None));
    // Sound as now.
    let pcm_only = crate::ClientCapabilities {
        audio_codecs: vec![AudioCodec::RawPcm],
        ..capable.clone()
    };
    assert!(!accepts(&pcm_only, &screen, AudioCodec::Opus, None));
    assert!(!accepts(&capable, &screen, AudioCodec::Opus, Some(6)));
    let surround = crate::ClientCapabilities {
        audio_channels: Some(8),
        ..capable
    };
    assert!(accepts(&surround, &screen, AudioCodec::Opus, Some(6)));
}

#[tokio::test]
async fn a_viewer_of_a_screen_without_audio_is_told_so() -> Result<()> {
    let link = link().await?;
    let peer = link.host.clone();
    let (mut spec, _) = attachment::fixture_spec(peer, 7);
    assert!(!Watching::of(&spec, None).audio_off);
    // Otherwise its stall check ends a still screen that sends no audio.
    spec.audio_plan.off = true;
    assert!(Watching::of(&spec, None).audio_off);
    Ok(())
}

#[tokio::test]
async fn every_joined_screen_hears_closed_from_mygs() -> Result<()> {
    let link = link().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let hub = Hub::default();
    sending_lane(&hub, 2, peer);
    // What `RunningGame::end_viewers` does when the lead or the host closes the game.
    let (code, text) = mss_transport::CloseReason::ClosedByMygs.close_args();
    hub.end(code, text);
    assert_eq!(hub.len(), 0);
    let closed = tokio::time::timeout(Duration::from_secs(5), connection.closed()).await?;
    let quinn::ConnectionError::ApplicationClosed(close) = closed else {
        panic!("unexpected close: {closed}");
    };
    assert_eq!(
        mss_transport::CloseReason::from_close(close.error_code.into_inner(), &close.reason),
        Some(mss_transport::CloseReason::ClosedByMygs)
    );
    // An older client reads the shared text as Game ended, never a failure.
    assert_eq!(&close.reason[..], b"game ended");
    Ok(())
}

fn tee_over(
    hub: &Hub,
    packets: &[mss_capture::CapturePacket],
) -> Tee<mpsc::Receiver<mss_capture::CapturePacket>, impl FnMut() + Send + use<>> {
    let (sender, source) = mpsc::channel(16);
    for packet in packets {
        sender.try_send(packet.clone()).unwrap();
    }
    Tee {
        source,
        hub: hub.clone(),
        replay_pending: false,
        keyframe: || {},
    }
}

#[tokio::test]
async fn the_producer_outlives_a_departed_lead_while_joined_screens_remain() -> Result<()> {
    let gone = || -> Result<()> { Err(quinn::ConnectionError::LocallyClosed.into()) };
    let hub = Hub::default();
    let mut lane = hub.add(9, true, false);
    let mut tee = tee_over(&hub, &[video(1, true), video(2, false)]);
    // The lead's connection ended: the joined screen still gets every packet, in order,
    // until the source ends; the lead's end stays a disconnect.
    let ended = outlive_lead(gone(), &mut tee).await;
    assert!(ended.is_err());
    assert_eq!(lane.try_recv().map(|p| p.pts_ns).ok(), Some(1));
    assert_eq!(lane.try_recv().map(|p| p.pts_ns).ok(), Some(2));
    assert!(!hub.has_original_lead());

    // No joined screen: the lead's end returns at once, as before.
    let empty = Hub::default();
    let mut tee = tee_over(&empty, &[video(3, true)]);
    let ended = outlive_lead(gone(), &mut tee).await.unwrap_err();
    assert!(attachment::is_peer_disconnect(&ended));
    assert_eq!(tee.source.try_recv().map(|p| p.pts_ns).ok(), Some(3));
    // A real failure is never hidden behind the joined screens.
    let mut tee = tee_over(&hub, &[video(4, true)]);
    let failed = outlive_lead(Err(anyhow::anyhow!("encoder died")), &mut tee).await;
    assert!(!attachment::is_peer_disconnect(&failed.unwrap_err()));
    Ok(())
}

#[tokio::test]
async fn a_lead_that_leaves_on_an_open_connection_stops_being_sent_to() -> Result<()> {
    let hub = Hub::default();
    let sending = tokio::spawn({
        let hub = hub.clone();
        async move { until_lead_gone(&hub, std::future::pending()).await }
    });
    tokio::task::yield_now().await;
    hub.leave_lead();
    let ended = tokio::time::timeout(Duration::from_secs(1), sending).await??;
    assert!(attachment::is_peer_disconnect(&ended.unwrap_err()));
    // A fresh attachment's hub starts with its lead present.
    let fresh = Hub::default();
    let still = tokio::time::timeout(
        Duration::from_millis(50),
        until_lead_gone(&fresh, std::future::pending()),
    )
    .await;
    assert!(still.is_err());
    Ok(())
}

/// Real libx265 IDR followed by its first dependent picture.
fn hevc_pair() -> [Packet; 2] {
    let stream = include_bytes!("../../mss/transport/tests/fixtures/hevc_key_every_2.h265");
    let delimiter = [0, 0, 0, 1, 35 << 1];
    let starts: Vec<_> = (0..stream.len())
        .filter(|&index| stream[index..].starts_with(&delimiter))
        .take(3)
        .collect();
    std::array::from_fn(|index| Packet {
        payload: stream[starts[index]..starts[index + 1]].to_vec(),
        ..video(1 + index as u64, index == 0)
    })
}

#[test]
fn packets_with_no_viewers_do_not_seed_join_replay() {
    let hub = Hub::default();
    hub.configure(VideoCodec::Hevc, 10_000, None);
    let [key, inter] = hevc_pair();
    let now = Instant::now();
    assert!(!hub.offer(&key, now));
    let mut viewer = hub.add(2, true, false);
    assert!(hub.offer(&inter, now));
    assert!(viewer.try_recv().is_err());
}

#[tokio::test]
async fn cold_join_gets_a_paced_decodable_chain_without_an_encoder_idr() -> Result<()> {
    let link = link().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let hub = Hub::default();
    hub.configure(VideoCodec::Hevc, 1000, None);
    let [key, inter] = hevc_pair();
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let mut producer = Tee {
        source: std::collections::VecDeque::from([key.clone(), inter.clone()]),
        hub: hub.clone(),
        replay_pending: false,
        keyframe: || {
            asked.fetch_add(1, Ordering::Relaxed);
        },
    };
    let _existing = hub.add(1, true, false);
    assert_eq!(producer.next().await?.pts_ns, key.pts_ns);
    sending_lane(&hub, 2, peer);
    assert_eq!(producer.next().await?.pts_ns, inter.pts_ns);
    assert_eq!(asked.load(Ordering::Relaxed), 0);
    assert!(producer.take_replay().is_none());
    let mut fragment = Reassembler::default();
    let mut fec = FecDecoder::default();
    let mut units = AccessUnitReassembler::default();
    let mut decoder_gate = mss_transport::hevc_recovery::KeyframeGate::hevc();
    let started = Instant::now();
    let mut arrivals = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        for (id, expected) in [key, inter].iter().enumerate() {
            loop {
                let datagram = connection.read_datagram().await?;
                let now = Instant::now();
                if let Some(frame) = fragment.push(&datagram, now)? {
                    for frame in fec.push(frame, now)? {
                        if frame.kind == MediaKind::Video
                            && let Some(unit) = units.push(frame, now)?
                        {
                            assert_eq!(unit.frame_id, id as u64);
                            assert_eq!(unit.pts_ns, Some(expected.pts_ns));
                            assert_eq!(unit.payload, expected.payload);
                            assert!(decoder_gate.accept(&unit.payload));
                            arrivals.push(now);
                        }
                    }
                }
                if arrivals.len() > id {
                    break;
                }
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let key_wire_time =
        Duration::from_nanos(hevc_pair()[0].payload.len() as u64 * 8_000_000 / 2000);
    assert!(arrivals[1].duration_since(started) >= key_wire_time);
    eprintln!(
        "cached HEVC over loopback QUIC at 2000 kbps cap: keyframe at {:?}, caught up at {:?}",
        arrivals[0] - started,
        arrivals[1] - started
    );
    assert_eq!(decoder_gate.recovered, 1);
    Ok(())
}

#[test]
fn expired_or_oversized_cache_falls_back_to_the_limited_encoder_idr() {
    for oversize in [false, true] {
        let hub = Hub::default();
        hub.configure(VideoCodec::Hevc, 30_000, None);
        let [key, mut inter] = hevc_pair();
        let now = Instant::now();
        let _existing = hub.add(2, true, false);
        assert!(!hub.offer(&key, now));
        let joined = if oversize {
            inter.payload.resize(2 * 1024 * 1024, 7);
            assert_eq!(hub.distribute(&inter, now), (true, false, false));
            now + Duration::from_millis(1)
        } else {
            now + Duration::from_millis(251)
        };
        let mut viewer = hub.add(3, true, false);
        assert!(hub.offer(&video(3, false), joined));
        assert!(!hub.offer(&video(4, false), joined));
        assert!(viewer.try_recv().is_err());
        assert!(!hub.offer(&video(5, true), joined));
        assert_eq!(viewer.try_recv().unwrap().pts_ns, 5);
    }
}

#[tokio::test]
async fn suspension_keeps_audio_and_a_good_lane_live_and_replays_only_to_the_resuming_lane()
-> Result<()> {
    for weak in [1, 2] {
        let hub = Hub::default();
        hub.configure(VideoCodec::Hevc, 10_000, None);
        let [key, inter] = hevc_pair();
        let now = Instant::now();
        let mut viewer = hub.add(2, true, false);
        assert!(!hub.offer(&key, now));
        assert_eq!(viewer.next().await?.pts_ns, key.pts_ns);

        hub.apply_rate(1, 4000, &[weak], &[]);
        let sound = Packet {
            kind: mss_capture::CaptureKind::Audio,
            ..video(3, false)
        };
        assert_eq!(hub.distribute(&sound, now), (true, false, false));
        assert_eq!(viewer.next().await?.kind, mss_capture::CaptureKind::Audio);
        assert_eq!(hub.distribute(&key, now), (weak != 1, false, false));
        if weak == 2 {
            assert!(viewer.try_recv().is_err());
            assert!(!hub.keyframe_due(2, now));
        } else {
            assert_eq!(viewer.next().await?.pts_ns, key.pts_ns);
        }

        hub.apply_rate(1, 5000, &[], &[(weak, 5700)]);
        assert_eq!(
            hub.distribute(&inter, now + Duration::from_millis(1)),
            (true, false, weak == 1)
        );
        let lead_replay = hub.stream().lead_replay.take();
        assert_eq!(viewer.next().await?.pts_ns, inter.pts_ns);
        let replay = if weak == 1 {
            assert!(viewer.take_replay().is_none());
            lead_replay
        } else {
            assert!(lead_replay.is_none());
            viewer.take_replay()
        }
        .expect("resuming lane gets the random-access picture");
        assert_eq!(replay.wire_kbps, 5700);
        assert_eq!(replay.frames.len(), 1);
        assert_eq!(replay.frames[0].payload, key.payload);
    }
    Ok(())
}

#[test]
fn pending_join_holds_the_cache_until_the_reply_is_released() {
    let hub = Hub::default();
    hub.configure(VideoCodec::Hevc, 10_000, None);
    let [key, inter] = hevc_pair();
    let now = Instant::now();
    let mut viewer = hub.add(2, false, false);
    assert!(!hub.offer(&key, now));
    assert!(viewer.try_recv().is_err());
    hub.ready(2);
    assert!(!hub.offer(&inter, now));
    assert_eq!(viewer.try_recv().unwrap().pts_ns, inter.pts_ns);
    assert_eq!(viewer.take_replay().unwrap().frames[0].payload, key.payload);
}

#[tokio::test]
async fn joining_a_still_picture_uses_the_cache_on_the_audio_clock() -> Result<()> {
    let hub = Hub::default();
    hub.configure(VideoCodec::Hevc, 10_000, None);
    let [key, inter] = hevc_pair();
    let now = Instant::now();
    let _existing = hub.add(1, true, false);
    assert!(!hub.offer(&key, now));
    assert!(!hub.offer(&inter, now));
    let mut viewer = hub.add(2, true, false);
    let audio = Packet {
        kind: mss_capture::CaptureKind::Audio,
        ..video(3, false)
    };
    assert!(!hub.offer(&audio, now));
    assert_eq!(viewer.next().await?.kind, mss_capture::CaptureKind::Audio);
    assert_eq!(viewer.next().await?.payload, inter.payload);
    let replay = viewer.take_replay().unwrap();
    assert_eq!(replay.frames.len(), 1);
    assert_eq!(replay.frames[0].payload, key.payload);
    Ok(())
}

fn audio(pts_ns: u64) -> mss_capture::CapturePacket {
    mss_capture::CapturePacket {
        kind: mss_capture::CaptureKind::Audio,
        keyframe: false,
        ..video(pts_ns, false)
    }
}

/// Play here staged on the running stream: the new screen is silent
/// until it leads, so the game is heard on one device, and its first picture is reported.
#[test]
fn a_staged_screen_is_silent_until_it_leads_and_reports_its_first_picture() {
    let hub = Hub::default();
    let (mut staged, first) = hub.add_lane(3, true, 99, true, false);
    let mut first = first.expect("a staged lane reports its first picture");
    assert_eq!(hub.epoch_of(3), Some(99));
    let mut joined = hub.add(2, true, false);
    let now = Instant::now();
    hub.offer(&audio(1), now);
    assert!(first.try_recv().is_err());
    hub.offer(&video(2, true), now);
    hub.offer(&audio(3), now);
    assert!(first.try_recv().is_ok());
    assert_eq!(staged.try_recv().map(|p| p.pts_ns).ok(), Some(2));
    assert!(staged.sound.try_recv().is_err(), "no audio before it leads");
    // The joined screen hears everything.
    assert_eq!(joined.sound.try_recv().map(|p| p.pts_ns).ok(), Some(1));
    hub.unmute(3);
    hub.offer(&audio(4), now);
    assert_eq!(staged.sound.try_recv().map(|p| p.pts_ns).ok(), Some(4));
}

/// A staged switch moves the separate cursor with the lead: the old lead's say ends at the
/// cut, the new lead keeps its cursor stream through the rebuild, and a screen without the
/// capability keeps the cursor in the picture.
#[test]
fn a_staged_switch_leaves_the_separate_cursor_flag_correct() {
    let (_, snapshots) = tokio::sync::watch::channel(mss_media::cursor::CursorSnapshot::default());
    for capable in [true, false] {
        let hub = Hub::new(cursor::Group::default());
        let group = hub.cursor.clone();
        hub.attach_lead(1, true);
        let old = group.open(1, snapshots.clone()).unwrap();
        old.draw(true);
        assert!(group.apart_requested());

        // Staged: the new screen receives the picture before it leads.
        let (lane, _) = hub.add_lane(3, false, 0, true, capable);
        assert!(!group.apart_requested(), "staged screen not drawing yet");
        let new = group.open(3, snapshots.clone());
        assert_eq!(new.is_some(), capable);
        if let Some(new) = &new {
            new.draw(true);
        }
        assert_eq!(group.apart_requested(), capable);

        // Cut over: the old lead's cursor writer goes.
        hub.unmute(3);
        hub.leave_lead();
        drop(old);
        assert_eq!(group.apart_requested(), capable);

        // The rebuild after the cut: a fresh hub, the old lane ends with the old capture.
        let rebuilt = Hub::new(group.clone());
        rebuilt.attach_lead(3, capable);
        hub.clear();
        drop(lane);
        drop(hub);
        assert_eq!(group.apart_requested(), capable);
        if let Some(new) = &new {
            // Still the live writer: its choice still counts.
            new.draw(false);
            assert!(!group.apart_requested());
            new.draw(true);
            assert!(group.apart_requested());
        }
        rebuilt.leave_lead();
        assert!(!group.apart_requested());
    }
}

/// After a staged switch the new lead's lane stays in the old hub, whose Stream its own
/// sender holds: only `drop_lanes` ends that sender, without closing its connection.
#[tokio::test]
async fn dropped_lanes_end_their_senders_without_a_close() -> Result<()> {
    let link = link().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let hub = Hub::default();
    let packets = hub.add(4, true, false);
    let held = hub.clone();
    let task = tokio::spawn(async move {
        let mut packets = packets;
        let _ = packets.next().await;
        drop(held);
    });
    let stream = Arc::downgrade(&hub.stream);
    hub.set_sender(
        4,
        Sender {
            rate: bitrate::Lane {
                route: MediaRoute::quic(peer.clone()),
                feedback: Default::default(),
                audio_kbps: 0,
                fec_enabled: true,
            },
            task,
        },
    );
    hub.drop_lanes();
    drop(hub);
    tokio::time::timeout(Duration::from_secs(2), async {
        while stream.strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("the lane's sender still holds the hub")?;
    assert!(connection.close_reason().is_none());
    Ok(())
}
