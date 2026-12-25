use super::*;
// `link` here is the rate fixture below; the loopback QUIC pair is `loopback`.
use crate::runtime::output::tests::{Link, link as loopback};
use mss_transport::DeliveryWindow;

#[test]
fn udp_loss_comes_from_reported_sequence_counts() {
    let rtt = Duration::from_millis(12);
    let stats = UdpMediaStats {
        datagrams: 500,
        bytes: 1_048_000,
        dropped: 0,
    };
    let report = DeliveryReport {
        interval_ms: 1000,
        received_bytes: 500_000,
        video_bytes: 450_000,
        udp_expected: Some(1000),
        udp_received: Some(990),
        ..Default::default()
    };
    let obs = Observation::udp(stats, Some(report), rtt, 1000);
    assert_eq!(
        (obs.sent, obs.lost, obs.offered_kbps, obs.rtt),
        (1000, 10, 8384, rtt)
    );
    assert!(VideoRate::new(8000, 12000, mss_audio::AudioCodec::Opus, false).congested(&obs));
    let absent = Observation::udp(stats, None, rtt, 1000);
    assert_eq!((absent.sent, absent.lost), (0, 0));
}

#[tokio::test]
async fn variable_frame_sizes_do_not_look_like_loss() -> Result<()> {
    let link = loopback().await?;
    let (peer, connection) = (link.host.clone(), link.device.clone());
    let server =
        UdpMediaServer::bind(link.server.local_addr()?.ip(), peer.remote_address().ip()).await?;
    let udp = UdpMediaClient::connect(
        (connection.remote_address().ip(), server.port()).into(),
        server.token(),
    )
    .await?;
    assert!(
        server
            .wait_for_client(Duration::from_secs(1))
            .await?
            .is_some()
    );
    let started = Instant::now();
    let mut delivery = DeliveryWindow::new(started);
    let mut buf = [0; 1200];
    let mut rx = Reassembler::default();
    let mut media = Reassembler::default();
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut previous: Option<(DeliveryReport, u64)> = None;
        for (window, sizes) in [[600, 10_000, 900], [48_000, 800, 14_000]]
            .into_iter()
            .enumerate()
        {
            let mut sent = 0;
            for (frame, size) in sizes.into_iter().enumerate() {
                let parts = fragment_epoch(
                    MediaKind::Video,
                    7,
                    (window * 3 + frame) as u64,
                    &vec![0x13; size],
                    server.max_datagram(),
                )?;
                sent += parts.len() as u32;
                for packet in parts {
                    server.send(&packet).await?;
                    assert_eq!(udp.recv(&mut buf).await?, Some(packet.len()));
                    if let Some(frame) = media.push(&buf[..packet.len()], Instant::now())? {
                        delivery.received(&frame);
                    }
                }
            }
            let at = started + Duration::from_secs(window as u64 + 1);
            let due = delivery.sample(at, Some(&udp)).context("no report due")?;
            delivery.send_report(&connection, 7, due)?;
            let frame = loop {
                if let Some(frame) = rx.push(&peer.read_datagram().await?, Instant::now())? {
                    break frame;
                }
            };
            let report =
                DeliveryReport::decode(&frame.payload).context("missing delivery report")?;
            assert_eq!(report.udp_counts(), Some((sent, sent)));
            assert_eq!(
                report.received_bytes,
                sizes.into_iter().sum::<usize>() as u32
            );
            let total = server.stats();
            if let Some((earlier, before)) = previous {
                // The host's sampler sees the larger second burst while the
                // freshest receiver report still describes the first burst.
                assert!(report.received_bytes > 4 * earlier.received_bytes);
                let obs = Observation::udp(
                    UdpMediaStats {
                        bytes: total.bytes - before,
                        ..Default::default()
                    },
                    Some(earlier),
                    Duration::ZERO,
                    1000,
                );
                assert_eq!(
                    (obs.sent, obs.lost),
                    (u64::from(earlier.udp_expected.unwrap()), 0)
                );
            }
            previous = Some((report, total.bytes));
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[test]
fn quic_media_still_uses_quic_stats() {
    let mut previous = quinn::ConnectionStats::default();
    previous.path.sent_packets = 200;
    previous.path.lost_packets = 3;
    previous.udp_tx.bytes = 8000;
    let mut current = previous;
    current.path.sent_packets += 50;
    current.path.lost_packets += 2;
    current.udp_tx.bytes += 21_000;
    current.path.rtt = Duration::from_millis(6);
    let report = DeliveryReport {
        interval_ms: 1000,
        received_bytes: 10,
        ..Default::default()
    };
    let obs = Observation::quic(previous, current, Some(report), 1050);
    assert_eq!((obs.sent, obs.lost, obs.offered_kbps), (50, 2, 160));
    assert_eq!(obs.rtt, current.path.rtt);
    assert_eq!(obs.report, Some(report));
}

#[test]
fn adaptive_rate_leaves_audio_capacity_and_probes_above_initial_rate() {
    let mut rate = VideoRate::new(30_000, 32_000, mss_audio::AudioCodec::RawPcm, true);
    // Synthetic bottleneck drops from a clean 50 Mbps link to 25 Mbps.
    // Count wire bytes for audio and parity; only the video budget changes.
    let sample = |capacity: u32, video: u32| {
        let offered = (video + 1536 + 256) * 125 / 100;
        let delivered = offered.min(capacity);
        Observation {
            sent: offered.into(),
            offered_kbps: offered.into(),
            lost: (offered - delivered).into(),
            report: Some(DeliveryReport {
                interval_ms: 1000,
                received_bytes: delivered * 125,
                video_bytes: video.min(delivered) * 125,
                ..Default::default()
            }),
            ..Default::default()
        }
    };
    assert_eq!(rate.update(sample(50_000, rate.kbps)), None);
    assert_eq!(rate.update(sample(25_000, rate.kbps)), Some(16_208));
    assert_eq!(rate.update(sample(50_000, rate.kbps)), None);
    assert_eq!(rate.update(sample(50_000, rate.kbps)), Some(21_608));
    assert_eq!(rate.update(sample(50_000, rate.kbps)), None);
    assert_eq!(rate.update(sample(50_000, rate.kbps)), Some(30_000));
    assert_eq!(rate.update(sample(50_000, rate.kbps)), None);
    assert_eq!(rate.update(sample(50_000, rate.kbps)), None);
    assert_eq!(rate.update(sample(50_000, rate.kbps)), Some(32_000));
    for _ in 0..90 {
        rate.update(sample(50_000, rate.kbps));
    }
    assert_eq!(
        rate.kbps, 32_000,
        "respect the encoder ceiling above the seed"
    );
}

#[test]
fn a_missed_deadline_cannot_demonstrate_a_starting_rate() {
    let sample = Observation {
        sent: 1000,
        report: Some(DeliveryReport {
            interval_ms: 1000,
            video_bytes: 1_000_000,
            late_frames: 1,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(sample.healthy_delivery(8000), None);
    let mut rate = VideoRate::new(8000, 90_000, mss_audio::AudioCodec::Opus, false);
    assert!(!rate.congested(&sample));
}

fn stalled_video() -> Observation {
    Observation {
        sent: 500,
        offered_kbps: 20_400,
        report: Some(DeliveryReport {
            interval_ms: 1000,
            received_bytes: 125,
            late_frames: 2,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn static_picture() -> Observation {
    Observation {
        sent: 500,
        report: Some(DeliveryReport {
            interval_ms: 1000,
            received_bytes: 60_000,
            video_bytes: 2000,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn one_bad_second_cuts_at_most_half() {
    let mut rate = VideoRate::new(20_000, MAX_VIDEO_KBPS, mss_audio::AudioCodec::Opus, false);
    assert_eq!(rate.update(stalled_video()), Some(10_000));
}

#[test]
fn after_a_dip_the_rate_returns_to_the_rate_before_the_cut() {
    let mut rate = VideoRate::new(20_000, MAX_VIDEO_KBPS, mss_audio::AudioCodec::Opus, false);
    assert_eq!(rate.update(stalled_video()), Some(10_000));
    assert_eq!(rate.update(static_picture()), None);
    assert_eq!(rate.update(static_picture()), Some(13_332));
    assert_eq!(rate.update(static_picture()), None);
    assert_eq!(rate.update(static_picture()), Some(17_776));
    assert_eq!(rate.update(static_picture()), None);
    assert_eq!(rate.update(static_picture()), Some(20_000));

    // If the rate had already grown, consecutive cuts remember the higher target.
    for _ in 0..3 {
        let mut sample = moving(4, 0);
        let report = sample.report.as_mut().unwrap();
        report.video_bytes = 2_500_000;
        report.received_bytes = 2_550_000;
        sample.offered_kbps = 20_400;
        rate.update(sample);
    }
    assert_eq!(rate.kbps, 22_000);
    assert_eq!(rate.update(stalled_video()), Some(11_000));
    assert_eq!(rate.update(stalled_video()), None);
    assert_eq!(rate.update(stalled_video()), None);
    assert_eq!(rate.update(stalled_video()), None);
    assert_eq!(rate.update(stalled_video()), Some(5500));
    assert_eq!(rate.update(static_picture()), None);
    assert_eq!(rate.update(Observation::default()), None);
    assert_eq!(rate.update(static_picture()), None);
    let climb: Vec<_> = (0..12)
        .filter_map(|_| rate.update(static_picture()))
        .collect();
    assert_eq!(climb, [7332, 9776, 13_032, 17_376, 22_000]);
    assert_eq!(rate.before_cut, None);
}

#[test]
fn a_static_picture_climbs_back_to_the_start_but_not_above() {
    let mut rate = VideoRate::new(8000, MAX_VIDEO_KBPS, mss_audio::AudioCodec::Opus, false);
    rate.kbps = 7100;
    assert_eq!(
        rate.update(Observation {
            sent: 12,
            ..static_picture()
        }),
        None
    );
    assert_eq!(rate.update(static_picture()), Some(7810));
    assert_eq!(rate.update(static_picture()), None);
    assert_eq!(rate.update(static_picture()), Some(8000));
    for _ in 0..10 {
        assert_eq!(rate.update(static_picture()), None);
    }
}

#[test]
fn feedback_rejects_invalid_or_stale_reports() {
    let feedback = Feedback::default();
    let now = Instant::now();
    let report = DeliveryReport {
        interval_ms: 1000,
        received_bytes: 2000,
        video_bytes: 1000,
        ..Default::default()
    };
    let mut frame = MediaFrame {
        kind: MediaKind::Control,
        epoch: 5,
        frame_id: 10,
        pts_ns: None,
        payload: report.encode(),
    };
    feedback.accept(&frame, 2, true, now);
    feedback.accept(&frame, 5, false, now);
    frame.kind = MediaKind::Input;
    feedback.accept(&frame, 5, true, now);
    frame.kind = MediaKind::Control;
    frame.payload = vec![CONTROL_KEYFRAME];
    feedback.accept(&frame, 5, true, now);
    assert!(feedback.take(now).is_none());
    frame.payload = report.encode();
    feedback.accept(&frame, 5, true, now);
    assert_eq!(feedback.take(now), Some(report));
    // Replay and too-fast new report both ignored. A later valid report expires.
    feedback.accept(&frame, 5, true, now + SAMPLE_PERIOD);
    frame.frame_id += 1;
    feedback.accept(&frame, 5, true, now + Duration::from_millis(1));
    assert!(feedback.take(now + SAMPLE_PERIOD).is_none());
    feedback.accept(&frame, 5, true, now + SAMPLE_PERIOD);
    assert!(feedback.take(now + SAMPLE_PERIOD * 4).is_none());
}

fn moving(rtt_ms: u64, late_frames: u32) -> Observation {
    Observation {
        sent: 500,
        offered_kbps: 5400,
        report: Some(DeliveryReport {
            interval_ms: 1000,
            received_bytes: 675_000,
            video_bytes: 625_000,
            late_frames,
            ..Default::default()
        }),
        rtt: Duration::from_millis(rtt_ms),
        ..Default::default()
    }
}

#[test]
fn constant_extra_delay_is_the_path_and_a_lasting_rise_is_congestion() {
    let mut rate = VideoRate::new(5000, 5000, mss_audio::AudioCodec::Opus, false);
    assert_eq!(rate.update(Observation::default()), None);
    // One lucky 4 ms sample, then the path's usual 40 ms.
    rate.update(moving(4, 0));
    for _ in 0..60 {
        rate.update(moving(40, 0));
    }
    assert_eq!(rate.kbps, 5000);
    // A single spike is ignored; the second sample in a row is not.
    assert_eq!(rate.update(moving(90, 0)), None);
    assert_eq!(rate.update(moving(40, 0)), None);
    assert_eq!(rate.update(moving(90, 0)), None);
    assert_eq!(rate.update(moving(90, 0)), Some(3750));
    // Missed frames still count at once.
    let mut missed = moving(40, 2);
    missed.report.as_mut().unwrap().received_bytes = 125;
    let mut rate = VideoRate::new(5000, 5000, mss_audio::AudioCodec::Opus, false);
    assert_eq!(rate.update(missed), Some(2500));
}

#[test]
fn congestion_during_a_static_picture_keeps_the_target() {
    let mut rate = VideoRate::new(20_000, 90_000, mss_audio::AudioCodec::Opus, false);
    let menu = |offered_kbps| Observation {
        sent: 500,
        offered_kbps,
        report: Some(DeliveryReport {
            interval_ms: 1000,
            received_bytes: 235_000,
            video_bytes: 187_500, // 1500 kbps
            late_frames: 2,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(rate.update(menu(1900)), None);
    assert_eq!(rate.kbps, 20_000);
    // The host offered the whole target and little arrived: the path is full.
    assert_eq!(rate.update(menu(20_400)), Some(10_000));
}

#[test]
fn a_total_budget_leaves_room_for_parity_audio_and_overhead() {
    use mss_audio::AudioCodec::{Opus, RawPcm};
    // 60 Mbps total, Opus without audio parity: no FEC, 2+1 and one per four.
    assert_eq!(video_budget_kbps(60_000, Opus, None, 0), 53_616);
    assert_eq!(video_budget_kbps(60_000, Opus, None, 2), 35_744);
    assert_eq!(video_budget_kbps(60_000, Opus, None, 4), 42_892);
    assert_eq!(video_budget_kbps(60_000, Opus, None, 8), 47_658);
    // Reed-Solomon audio parity (4 + 2) and XOR (4 + 1) cost their share too.
    assert_eq!(video_budget_kbps(60_000, Opus, Some(true), 4), 42_841);
    assert_eq!(video_budget_kbps(60_000, Opus, Some(false), 4), 42_867);
    // Whatever the mode, picture plus parity, audio and input fit the total.
    for (total, audio, parity, width) in [
        (60_000, Opus, Some(true), 2),
        (20_000, RawPcm, Some(false), 4),
        (150_000, Opus, None, 8),
    ] {
        let video = u64::from(video_budget_kbps(total, audio, parity, width));
        let wire = video + video / width as u64 + 1536 * 6 / 4 + 256;
        assert!(wire <= u64::from(total), "{total} {width}: {wire}");
    }
    // A tiny total keeps the encoder's minimum rather than going to zero.
    assert_eq!(video_budget_kbps(1000, RawPcm, Some(true), 2), 1000);
}

#[test]
fn video_mode_keeps_the_chosen_rate_and_total_mode_starts_at_its_budget() {
    use mss_audio::AudioCodec::Opus;
    for fec in [false, true] {
        assert_eq!(
            manual_start_kbps(60_000, false, Opus, Some(true), fec),
            60_000
        );
    }
    assert_eq!(manual_start_kbps(60_000, true, Opus, None, false), 53_616);
    assert_eq!(manual_start_kbps(60_000, true, Opus, None, true), 42_892);
}

#[test]
fn a_new_route_starts_from_the_picture_size() {
    assert_eq!(starting_kbps(1280, 720, 60, false), 6633);
    assert_eq!(starting_kbps(1920, 1080, 60, false), 14_928);
    assert_eq!(starting_kbps(2560, 1440, 60, false), 26_541);
    assert_eq!(starting_kbps(3840, 2160, 60, false), 59_718);
    // A live change to 1080p drops a 4K stream's Automatic rate, within the limit.
    let mut video = VideoConfig::default();
    (video.width, video.height, video.fps) = (1920, 1080, 60);
    assert_eq!(restart_kbps(&video, None), 14_928);
    assert_eq!(restart_kbps(&video, Some(10_000)), 10_000);
}

/// Play here on the host itself after a phone start: the self-stream started a
/// 1080p60 HDR epoch at 17913 kbps and climbed. Over loopback it gets four times the ceiling.
#[test]
fn the_self_stream_gets_a_fixed_loopback_rate() {
    let mut video = VideoConfig::default();
    (video.width, video.height, video.fps, video.hdr) = (1920, 1080, 60, true);
    assert_eq!(loopback_kbps(&video, None), 95_548);
    assert!(loopback_kbps(&video, None) > restart_kbps(&video, None));
    // The owner's host-wide maximum still holds.
    assert_eq!(loopback_kbps(&video, Some(50_000)), 50_000);
    (video.width, video.height, video.fps) = (3840, 2160, 120);
    assert_eq!(loopback_kbps(&video, None), MAX_VIDEO_KBPS);
}

#[test]
fn the_picture_sets_a_ceiling_and_growth_stops_there() {
    // The same 0.16 bits for every pixel: 4K60 tops out near 80 Mbit/s.
    assert_eq!(ceiling_kbps(2560, 1440, 60, false), 35_389);
    assert_eq!(ceiling_kbps(3840, 2160, 60, false), 79_626);
    assert_eq!(ceiling_kbps(3840, 2160, 60, true), 95_551);
    assert_eq!(ceiling_kbps(1920, 1080, 60, false), 19_906);
    assert_eq!(ceiling_kbps(1920, 1080, 60, true), 23_887);
    assert_eq!(ceiling_kbps(640, 360, 30, false), 5000);
    assert_eq!(ceiling_kbps(7680, 4320, 240, true), MAX_VIDEO_KBPS);
    // 4K120, HEVC or AV1 Main10 HDR: under the 360 Mbit cap either way.
    assert_eq!(ceiling_kbps(3840, 2160, 120, false), 159_252);
    assert_eq!(ceiling_kbps(3840, 2160, 120, true), 191_102);
    let ceiling = ceiling_kbps(1920, 1080, 60, false);
    let mut rate = VideoRate::new(18_000, ceiling, mss_audio::AudioCodec::Opus, false);
    for _ in 0..30 {
        let bytes = rate.kbps * 125;
        rate.update(Observation {
            sent: 2000,
            report: Some(DeliveryReport {
                interval_ms: 1000,
                received_bytes: bytes,
                video_bytes: bytes,
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    assert_eq!(rate.kbps, ceiling);
}

#[test]
fn automatics_maximum_is_the_lowest_of_the_picture_the_host_and_the_device() {
    let video = |width, height, kbps| VideoConfig {
        width,
        height,
        fps: 60,
        bitrate_kbps: kbps,
        ..Default::default()
    };
    let four_k = |kbps, limit| adaptive_max_kbps(&video(3840, 2160, kbps), 360_000, 30_000, limit);
    // No cap, or one above the picture's ceiling: the ceiling.
    assert_eq!(four_k(59_718, None), 79_626);
    assert_eq!(four_k(59_718, Some(150_000)), 79_626);
    // A cap under it is the maximum, whether the device's or the host's set it.
    assert_eq!(four_k(50_000, Some(50_000)), 50_000);
    // It also sits over the host's default rate, which a small picture may climb to.
    let small = |limit| adaptive_max_kbps(&video(1920, 1080, 14_928), 360_000, 30_000, limit);
    assert_eq!(small(None), 30_000);
    assert_eq!(small(Some(20_000)), 20_000);
    assert_eq!(small(Some(50_000)), 30_000);
    // The encoder's own maximum is never passed.
    assert_eq!(
        adaptive_max_kbps(&video(3840, 2160, 40_000), 40_000, 30_000, None),
        40_000
    );
}

/// A link of `capacity` kbps: every sample offers the current rate plus audio.
fn link(rate: &VideoRate, capacity: u32) -> Observation {
    let offered = rate.kbps + 256 + mss_audio::DEFAULT_BITRATE as u32 / 1000;
    let delivered = offered.min(capacity);
    Observation {
        sent: 2000,
        offered_kbps: offered.into(),
        lost: u64::from(offered - delivered) * 2000 / u64::from(offered),
        report: Some(DeliveryReport {
            interval_ms: 1000,
            received_bytes: delivered * 125,
            video_bytes: rate.kbps.min(delivered) * 125,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Each sample index at which the rate changed, and the new rate.
fn steps(
    rate: &mut VideoRate,
    samples: usize,
    capacity: impl Fn(usize) -> u32,
) -> Vec<(usize, u32)> {
    (0..samples)
        .filter_map(|i| {
            let sample = link(rate, capacity(i));
            rate.update(sample).map(|kbps| (i, kbps))
        })
        .collect()
}

#[test]
fn a_clean_link_climbs_exactly_as_before() {
    let mut rate = VideoRate::new(20_000, 30_000, mss_audio::AudioCodec::Opus, false);
    // Recorded from the controller before hysteresis.
    assert_eq!(
        steps(&mut rate, 40, |_| 1_000_000),
        [(2, 22000), (5, 24200), (8, 26620), (11, 29282), (14, 30000)]
    );
}

#[test]
fn a_marginal_link_does_not_oscillate_every_few_seconds() {
    let mut rate = VideoRate::new(20_000, 30_000, mss_audio::AudioCodec::Opus, false);
    // Before hysteresis this went 15000/20000 every 3 samples: 40 steps in 60 samples.
    // Now the wait to retry the higher rate doubles: 2, 2, 4, 8, 16, 16 samples.
    assert_eq!(
        steps(&mut rate, 60, |_| 18_000),
        [
            (0, 15000),
            (2, 20000),
            (3, 15000),
            (5, 20000),
            (6, 15000),
            (10, 20000),
            (11, 15000),
            (19, 20000),
            (20, 15000),
            (36, 20000),
            (37, 15000),
            (53, 20000),
            (54, 15000)
        ]
    );
    // After the link clears and 30 cut-free samples pass, bounces are forgotten.
    let mut rate = VideoRate::new(20_000, 30_000, mss_audio::AudioCodec::Opus, false);
    steps(&mut rate, 12, |_| 18_000);
    assert_eq!(rate.bounces, 3);
    steps(&mut rate, 40, |_| 1_000_000);
    assert_eq!(rate.bounces, 0);
}

#[test]
fn a_link_pause_costs_one_cut_and_recovery_climbs_in_steps() {
    // Round 2 at 4K: a pause of four bad seconds went 50135 -> 37601 -> 28200 -> 21150
    // -> 15862, then straight back to 50135.
    let mut rate = VideoRate::new(50_135, 50_135, mss_audio::AudioCodec::Opus, false);
    // Frames arrive late while the link holds them, then all at once.
    let pause = || Observation {
        sent: 2000,
        offered_kbps: 50_000,
        report: Some(DeliveryReport {
            interval_ms: 1000,
            received_bytes: 50_000 * 125,
            late_frames: 2,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut changes = vec![];
    for _ in 0..4 {
        changes.push(rate.update(pause()));
    }
    assert_eq!(changes, [Some(37_601), None, None, None]);
    assert_eq!(rate.update(static_picture()), None);
    assert_eq!(rate.update(static_picture()), Some(50_135));

    // A long stall still cuts again, a settle period apart, and climbs back in steps.
    let mut rate = VideoRate::new(50_135, 50_135, mss_audio::AudioCodec::Opus, false);
    let cuts: Vec<_> = (0..9).filter_map(|_| rate.update(pause())).collect();
    assert_eq!(cuts, [37_601, 28_200, 21_150]);
    let climb: Vec<_> = (0..12)
        .filter_map(|_| rate.update(static_picture()))
        .collect();
    assert_eq!(climb, [28_200, 37_600, 50_135]);
}

#[test]
fn a_refused_bitrate_change_keeps_the_rate_and_the_next_sample_still_applies() {
    let mut rate = VideoRate::new(5000, 90_000, mss_audio::AudioCodec::Opus, false);
    let mut refuse = true;
    let mut apply = |_| {
        if std::mem::take(&mut refuse) {
            anyhow::bail!("encoder refused")
        }
        Ok(())
    };
    assert!(rate.step(moving(4, 2), true, &mut apply).is_err());
    assert_eq!(rate.kbps, 5000);
    assert_eq!(rate.before_cut, None);
    assert_eq!(
        rate.step(moving(4, 2), true, &mut apply).unwrap(),
        Some(3750)
    );
    assert_eq!(rate.kbps, 3750);
    assert_eq!(rate.update(static_picture()), None);
    let mut reject = |_| anyhow::bail!("encoder refused");
    assert!(rate.step(static_picture(), false, &mut reject).is_err());
    assert_eq!(rate.kbps, 3750);
    assert_eq!(rate.update(static_picture()), None);
    assert_eq!(rate.update(static_picture()), Some(5000));
}

#[tokio::test]
async fn estimates_reserve_each_lanes_own_audio_and_video_parity() -> Result<()> {
    let link = loopback().await?;
    let owner = Lane {
        route: MediaRoute::quic(link.host.clone()),
        feedback: Feedback::default(),
        audio_kbps: lane_audio_kbps(
            mss_audio::AudioCodec::Opus,
            mss_audio::AudioLayout::Stereo,
            Default::default(),
            None,
        ),
        fec_enabled: false,
    };
    let viewer = Lane {
        audio_kbps: lane_audio_kbps(
            mss_audio::AudioCodec::RawPcm,
            mss_audio::AudioLayout::Surround51,
            Default::default(),
            Some(true),
        ),
        fec_enabled: true,
        ..owner.clone()
    };
    let now = Instant::now();
    let obs = Observation {
        sent: 1000,
        lost: 10,
        offered_kbps: 12_000,
        report: Some(DeliveryReport {
            interval_ms: 1000,
            received_bytes: 1_000_000,
            video_bytes: 375_000,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut first = Sampler::default();
    let mut second = Sampler::default();
    first
        .estimate(&owner, &obs, Some(now), 8000, 10_000, false)
        .await;
    second
        .estimate(&viewer, &obs, Some(now), 8000, 10_000, false)
        .await;
    assert_eq!(first.estimate, Some((now, 6816)));
    assert_eq!(second.estimate, Some((now, 25)));
    Ok(())
}

async fn rate_test_lanes() -> Result<(Link, Lane, Lane)> {
    let link = loopback().await?;
    let lead = Lane {
        route: MediaRoute::quic(link.device.clone()),
        feedback: Feedback::default(),
        audio_kbps: 0,
        fec_enabled: false,
    };
    let viewer = Lane {
        route: MediaRoute::quic(link.host.clone()),
        feedback: Feedback::default(),
        ..lead.clone()
    };
    Ok((link, lead, viewer))
}

fn give_report(lane: &Lane, video_kbps: u32, late_frames: u32) {
    let video_bytes = video_kbps * 125;
    let report = DeliveryReport {
        interval_ms: 1000,
        received_bytes: video_bytes,
        video_bytes,
        late_frames,
        ..Default::default()
    };
    lane.feedback.state.lock().unwrap().latest = Some((Instant::now(), report));
}

async fn rate_tick() {
    tokio::time::advance(SAMPLE_PERIOD + Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn joining_and_leaving_holds_the_current_encoder_target() -> Result<()> {
    let (_link, lead, viewer) = rate_test_lanes().await?;
    let hub = viewers::Hub::default();
    let initial = 32_114;
    let cap = 35_325;
    let video = VideoConfig {
        bitrate_kbps: initial,
        ..Default::default()
    };
    tokio::time::pause();
    let (changes, mut applied) = tokio::sync::mpsc::unbounded_channel();
    let run = run_loop(
        lead.clone(),
        initial,
        cap,
        SingleRate::Adaptive(VideoRate::new(
            initial,
            cap,
            mss_audio::AudioCodec::Opus,
            false,
        )),
        Some(Shared {
            hub: &hub,
            video: &video,
            epoch: 7,
        }),
        |_, _| unreachable!(),
        |_, kbps| {
            changes.send(kbps)?;
            Ok(())
        },
        true,
    );
    tokio::pin!(run);
    let reports = async {
        rate_tick().await;
        hub.add_rate_test_lane(viewer.id(), viewer.clone());
        give_report(&lead, initial, 0);
        rate_tick().await;
        assert!(applied.try_recv().is_err());

        // A sustained healthy shared stream can still make a meaningful raise.
        for _ in 0..3 {
            give_report(&lead, initial, 0);
            give_report(&viewer, initial, 0);
            rate_tick().await;
        }
        assert_eq!(applied.try_recv().ok(), Some(cap));
        for _ in 0..2 {
            give_report(&lead, cap, 0);
            give_report(&viewer, cap, 0);
            rate_tick().await;
        }
        hub.remove(viewer.id());
        for _ in 0..4 {
            give_report(&lead, cap, 0);
            rate_tick().await;
        }
        assert_eq!(
            applied.try_recv().ok(),
            None,
            "leaving replayed the old target"
        );
    };
    tokio::select! {
        biased;
        done = &mut run => done?,
        () = reports => {},
    }
    Ok(())
}

#[tokio::test]
async fn the_lone_viewer_can_cut_and_raise_the_rate_after_the_lead_leaves() -> Result<()> {
    let (_link, lead, viewer) = rate_test_lanes().await?;
    let hub = viewers::Hub::default();
    let video = VideoConfig {
        width: 1920,
        height: 1080,
        bitrate_kbps: 8000,
        ..Default::default()
    };
    hub.add_rate_test_lane(viewer.id(), viewer.clone());

    tokio::time::pause();
    let (changes, mut applied) = tokio::sync::mpsc::unbounded_channel();
    let run = run_loop(
        lead,
        8000,
        10_000,
        SingleRate::Fixed,
        Some(Shared {
            hub: &hub,
            video: &video,
            epoch: 7,
        }),
        |_, _| unreachable!(),
        |_, kbps| {
            changes.send(kbps)?;
            Ok(())
        },
        true,
    );
    tokio::pin!(run);
    let reports = async {
        rate_tick().await;
        hub.leave_lead();
        give_report(&viewer, 6000, 2);
        rate_tick().await;
        assert!(
            applied.try_recv().is_err(),
            "lead departure changed the target"
        );
        for late_frames in [2, 0, 0, 0] {
            give_report(&viewer, 6000, late_frames);
            rate_tick().await;
        }
    };
    tokio::select! {
        biased;
        done = &mut run => done?,
        () = reports => {},
    }
    assert_eq!(applied.try_recv().ok(), Some(5144));
    assert_eq!(applied.try_recv().ok(), Some(5658));
    assert!(applied.try_recv().is_err());
    Ok(())
}
