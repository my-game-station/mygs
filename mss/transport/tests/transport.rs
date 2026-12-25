use mss_transport::*;
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Message {
    value: String,
}

#[tokio::test]
async fn encrypted_request_and_fragmented_media_round_trip() -> anyhow::Result<()> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let addr = server.local_addr()?;
    let task = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let message: Message = read_json(&mut recv).await.unwrap();
        write_json(&mut send, &message).await.unwrap();
        send.finish().unwrap();
        let mut reassembly = Reassembler::default();
        loop {
            let packet = conn.read_datagram().await.unwrap();
            if let Some(frame) = reassembly.push(&packet, Instant::now()).unwrap() {
                assert_eq!(frame.payload, vec![37u8; 4000]);
                assert_eq!(frame.kind, MediaKind::Video);
                break;
            }
        }
        conn.closed().await;
    });
    let (_endpoint, conn) = connect(addr, identity.certificate_der()).await?;
    let message = Message {
        value: "hello".into(),
    };
    assert_eq!(request::<_, Message>(&conn, &message).await?, message);
    for p in fragment(MediaKind::Video, 7, &vec![37u8; 4000], 1100)? {
        conn.send_datagram(p)?;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    conn.close(0u32.into(), b"test done");
    tokio::time::timeout(Duration::from_secs(3), task).await??;
    Ok(())
}

#[tokio::test]
async fn wrong_certificate_is_rejected() -> anyhow::Result<()> {
    let identity = ServerIdentity::generate()?;
    let wrong = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse::<SocketAddr>()?, &identity)?;
    let addr = server.local_addr()?;
    let task = tokio::spawn(async move {
        let _ = server.accept().await.unwrap().await;
    });
    assert!(connect(addr, wrong.certificate_der()).await.is_err());
    task.abort();
    Ok(())
}

#[test]
fn single_datagrams_reuse_the_callers_shard_allocation() -> anyhow::Result<()> {
    let mut reassembler = mss_transport::Reassembler::default();
    let mut scratch = Vec::with_capacity(1200);
    let backing = scratch.as_ptr();
    let now = std::time::Instant::now();
    for id in 0..32 {
        let body = [id as u8; 940];
        let packet = &mss_transport::fragment(mss_transport::MediaKind::Video, id, &body, 1200)?[0];
        let frame = reassembler
            .push_reusing(packet, now, &mut scratch)?
            .unwrap();
        assert_eq!(frame.payload, body);
        assert_eq!(frame.payload.as_ptr(), backing);
        assert_eq!(frame.frame_id, id);
        assert_eq!(reassembler.pending_bytes(), 0);
        scratch = frame.payload;
    }
    Ok(())
}

#[test]
fn identity_is_stable_and_owner_only() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("identity");
    let a = ServerIdentity::load_or_create(&path)?;
    let b = ServerIdentity::load_or_create(&path)?;
    assert_eq!(a.certificate_der(), b.certificate_der());
    assert_eq!(
        std::fs::metadata(path.join("identity.json"))?
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(std::fs::metadata(path)?.permissions().mode() & 0o777, 0o700);
    Ok(())
}

#[test]
fn frame_bounds_expiry_and_duplicates() -> anyhow::Result<()> {
    let now = Instant::now();
    let mut receiver = Reassembler::default();
    assert!(receiver.push(b"invalid", now).is_err());
    assert!(fragment(MediaKind::Video, 1, &vec![0; MAX_FRAME + 1], 1200).is_err());
    let packets = fragment(MediaKind::Audio, 1, &[19; 2000], 1000)?;
    assert!(receiver.push(&packets[0], now)?.is_none());
    assert!(receiver.push(&packets[0], now)?.is_none());
    assert_eq!(receiver.pending_frames(), 1);
    receiver.expire(now + Duration::from_secs(1));
    assert_eq!(receiver.pending_frames(), 0);
    assert_eq!(receiver.pending_bytes(), 0);
    for i in 0..20 {
        let packet = fragment(MediaKind::Video, i, &[0; 2000], 1000)?;
        let _ = receiver.push(&packet[0], now);
        assert!(receiver.pending_frames() <= MAX_PENDING_FRAMES);
        assert!(receiver.pending_bytes() <= MAX_PENDING_BYTES);
    }
    Ok(())
}

#[tokio::test]
async fn oversized_control_is_rejected_before_allocation() {
    // Serialization limits are enforced before a stream is needed.
    assert!(
        encode_control(&Message {
            value: "x".repeat(MAX_CONTROL)
        })
        .is_err()
    );
}

#[test]
fn reverse_order_and_conflicting_fragment_metadata() -> anyhow::Result<()> {
    let now = Instant::now();
    let payload: Vec<_> = (0..10000).map(|n| (n % 251) as u8).collect();
    let packets = fragment(MediaKind::Video, 37, &payload, 1200)?;
    let mut receiver = Reassembler::default();
    for packet in packets.iter().rev().take(packets.len() - 1) {
        assert!(receiver.push(packet, now)?.is_none());
    }
    let frame = receiver.push(&packets[0], now)?.unwrap();
    assert_eq!(frame.payload, payload);
    assert_eq!(receiver.pending_bytes(), 0);
    let mut receiver = Reassembler::default();
    receiver.push(&packets[0], now)?;
    let mut altered = packets[0].to_vec();
    *altered.last_mut().unwrap() ^= 1;
    assert!(receiver.push(&altered, now).is_err());
    let mut altered = packets[0].to_vec();
    altered[20..24].copy_from_slice(&((MAX_FRAME + 1) as u32).to_be_bytes());
    assert!(receiver.push(&altered, now).is_err());
    assert_eq!(receiver.pending_frames(), 1);
    Ok(())
}

#[tokio::test]
async fn untrusted_control_length_never_allocates_claimed_payload() -> anyhow::Result<()> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let addr = server.local_addr()?;
    let task = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        let (_send, mut recv) = conn.accept_bi().await.unwrap();
        let result: anyhow::Result<Message> = read_json(&mut recv).await;
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("invalid control message length")
        );
    });
    let (_endpoint, conn) = connect(addr, identity.certificate_der()).await?;
    let (mut send, _recv) = conn.open_bi().await?;
    send.write_all(&u32::MAX.to_be_bytes()).await?;
    send.finish()?;
    tokio::time::timeout(Duration::from_secs(2), task).await??;
    Ok(())
}

#[tokio::test]
async fn event_finish_only_succeeds_between_frames() -> anyhow::Result<()> {
    use quinn::{ReadError, ReadExactError};

    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let (client, peer) = tokio::join!(
        connect(server.local_addr()?, identity.certificate_der()),
        async { server.accept().await.unwrap().await },
    );
    let (_endpoint, client) = client?;
    let peer = peer?;

    tokio::time::timeout(Duration::from_secs(3), async {
        let message = Message {
            value: "event".into(),
        };
        let mut send = peer.open_uni().await?;
        write_event_json(&mut send, &message).await?;
        send.finish()?;
        let mut recv = client.accept_uni().await?;
        assert_eq!(read_event_json_or_end(&mut recv).await?, Some(message));
        assert_eq!(read_event_json_or_end::<Message>(&mut recv).await?, None);
        let error = read_json::<Message>(&mut recv).await.unwrap_err();
        assert_eq!(
            error.downcast_ref(),
            Some(&ReadExactError::FinishedEarly(0))
        );

        for (bytes, read) in [
            (&[0, 0][..], 2),
            (&[0, 0, 0, 5][..], 0),
            (&[0, 0, 0, 5, b'{'][..], 1),
        ] {
            let mut send = peer.open_uni().await?;
            send.write_all(bytes).await?;
            send.finish()?;
            let mut recv = client.accept_uni().await?;
            let error = read_event_json_or_end::<Message>(&mut recv)
                .await
                .unwrap_err();
            assert_eq!(
                error.downcast_ref(),
                Some(&ReadExactError::FinishedEarly(read))
            );
        }

        let mut send = peer.open_uni().await?;
        send.reset(1u32.into())?;
        let mut recv = client.accept_uni().await?;
        let error = read_event_json_or_end::<Message>(&mut recv)
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref(),
            Some(&ReadExactError::ReadError(ReadError::Reset(1u32.into())))
        );
        Ok(())
    })
    .await?
}

#[test]
fn reused_identity_rejects_exposed_permissions_and_corruption() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    ServerIdentity::load_or_create(dir.path())?;
    let path = dir.path().join("identity.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
    assert!(ServerIdentity::load_or_create(dir.path()).is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::fs::write(path, b"invalid")?;
    assert!(ServerIdentity::load_or_create(dir.path()).is_err());
    Ok(())
}

#[test]
fn stream_epochs_cannot_mix_same_frame_fragments() -> anyhow::Result<()> {
    let session = format!("000000000000002a{}", "0".repeat(48));
    assert_eq!(epoch_for_session(&session)?, 42);
    assert!(epoch_for_session("not-a-session").is_err());
    assert!(epoch_for_session(&"0".repeat(64)).is_err());
    let a = fragment_epoch(MediaKind::Video, 41, 0, &[1; 3000], 1100)?;
    let b = fragment_epoch(MediaKind::Video, 42, 0, &[2; 3000], 1100)?;
    let mut receiver = Reassembler::default();
    let mut frames = vec![];
    for (left, right) in a.iter().zip(b.iter()) {
        for p in [left, right] {
            if let Some(frame) = receiver.push(p, Instant::now())? {
                frames.push(frame)
            }
        }
    }
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].epoch, 41);
    assert_eq!(frames[0].payload, [1; 3000]);
    assert_eq!(frames[1].epoch, 42);
    assert_eq!(frames[1].payload, [2; 3000]);
    assert!(
        receiver
            .push(b"MGS2xxxxxxxxxxxxxxxxxxxx", Instant::now())
            .is_err()
    );
    Ok(())
}

#[test]
fn timed_wire_preserves_pts_and_rejects_fragment_disagreement() -> anyhow::Result<()> {
    let now = Instant::now();
    let packets = fragment_timed(MediaKind::Audio, 42, 0, 123456789, &[7; 3000], 1100)?;
    let mut r = Reassembler::default();
    let mut got = None;
    for p in &packets {
        if let Some(frame) = r.push(p, now)? {
            got = Some(frame)
        }
    }
    assert_eq!(got.unwrap().pts_ns, Some(123456789));
    let mut r = Reassembler::default();
    r.push(&packets[0], now)?;
    let mut wrong = packets[1].to_vec();
    wrong[32..40].copy_from_slice(&99u64.to_be_bytes());
    assert!(r.push(&wrong, now).is_err());
    assert!(fragment_timed(MediaKind::Video, 42, 1, MAX_PTS_NS + 1, &[1], 1100).is_err());
    Ok(())
}

#[test]
fn stamped_header_round_trips_and_old_headers_report_no_host_time() -> anyhow::Result<()> {
    let now = Instant::now();
    let payload = vec![5; 3000];
    let stamped = fragment_stamped(MediaKind::Video, 42, 0, 777, 4_250, &payload, 1100)?;
    assert!(stamped.len() > 1 && stamped.iter().all(|p| p.starts_with(b"MGS4")));
    let mut r = Reassembler::default();
    let mut got = None;
    for p in &stamped {
        got = r.push(p, now)?.or(got);
    }
    let frame = got.unwrap();
    assert_eq!((frame.pts_ns, frame.payload), (Some(777), payload.clone()));
    // One frame counts once however many shards repeat the stamp.
    assert_eq!(r.take_host_time_ms(), Some(4.25));
    assert_eq!(r.take_host_time_ms(), None);
    assert_eq!(r.take_capture_time_ms(), None);
    // Today's header parses unchanged and carries no host time.
    let mut r = Reassembler::default();
    for p in &fragment_timed(MediaKind::Video, 42, 1, 778, &payload, 1100)? {
        r.push(p, now)?;
    }
    assert_eq!(r.take_host_time_ms(), None);
    assert_eq!(r.take_capture_time_ms(), None);
    Ok(())
}

#[test]
fn a_rejected_datagram_never_counts_its_timing_stamp() -> anyhow::Result<()> {
    let now = Instant::now();
    let stamped = fragment_stamped(MediaKind::Video, 42, 0, 777, 4_250, &[5; 3000], 1100)?;
    let mut r = Reassembler::default();
    r.push(&stamped[0], now)?;
    // Same frame id, another PTS and stamp: refused as conflicting metadata.
    let mut wrong = stamped[1].to_vec();
    wrong[32..40].copy_from_slice(&99u64.to_be_bytes());
    wrong[40..44].copy_from_slice(&9_000u32.to_be_bytes());
    assert!(r.push(&wrong, now).is_err());
    assert_eq!(r.take_host_time_ms(), Some(4.25));
    Ok(())
}

#[test]
fn capture_stamped_header_round_trips_and_counts_each_frame_once() -> anyhow::Result<()> {
    let now = Instant::now();
    let payload = vec![5; 3000];
    let first = fragment_capture_stamped(42, 0, 777, Some(4_250), Some(2_500), &payload, 1100)?;
    let second = fragment_capture_stamped(42, 1, 778, None, Some(3_500), &[1], 1100)?;
    let mut r = Reassembler::default();
    assert!(first.len() > 1);
    for p in &first {
        assert_eq!(&p[..4], b"MGS5");
        assert_eq!(&p[40..44], &4_250u32.to_be_bytes());
        assert_eq!(&p[44..48], &2_500u32.to_be_bytes());
        assert!(p.len() <= 1100);
    }
    assert!(r.push(&first[0], now)?.is_none());
    assert!(r.push(&second[0], now)?.is_some());
    let mut got = None;
    for p in &first[1..] {
        got = r.push(p, now)?.or(got);
    }
    let frame = got.unwrap();
    assert_eq!(
        (frame.epoch, frame.pts_ns, frame.payload),
        (42, Some(777), payload)
    );
    assert_eq!(r.take_host_time_ms(), Some(4.25));
    assert_eq!(r.take_capture_time_ms(), Some(3.0));
    assert_eq!(r.take_capture_time_ms(), None);
    r.push(&second[0], now)?;
    assert_eq!(r.take_capture_time_ms(), None);
    Ok(())
}

#[test]
fn capture_stamped_header_omits_unknown_capture_and_keeps_encode_time() -> anyhow::Result<()> {
    let packets = fragment_capture_stamped(42, 0, 777, Some(4_250), None, &[1], 1100)?;
    assert_eq!(&packets[0][44..48], &u32::MAX.to_be_bytes());
    let mut r = Reassembler::default();
    assert!(r.push(&packets[0], Instant::now())?.is_some());
    assert_eq!(r.take_host_time_ms(), Some(4.25));
    assert_eq!(r.take_capture_time_ms(), None);
    Ok(())
}

#[test]
fn media_pts_has_no_one_day_lifecycle_limit() -> anyhow::Result<()> {
    let pts = 25 * 60 * 60 * 1_000_000_000;
    let packet = fragment_timed(MediaKind::Audio, 42, 0, pts, &[1; 4], 1100)?;
    let frame = Reassembler::default()
        .push(&packet[0], Instant::now())?
        .unwrap();
    assert_eq!(frame.pts_ns, Some(pts));
    assert!(fragment_timed(MediaKind::Audio, 42, 0, u64::MAX, &[1], 1100).is_err());
    Ok(())
}

#[tokio::test]
async fn revoked_refusal_is_a_typed_error() -> anyhow::Result<()> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let addr = server.local_addr()?;
    let task = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        for reply in [
            serde_json::json!({"ok":false,"message":"device revoked","reason":"revoked"}),
            serde_json::json!({"ok":false,"message":"pairing is turned off","reason":"closed"}),
        ] {
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let _: serde_json::Value = read_json(&mut recv).await.unwrap();
            write_json(&mut send, &reply).await.unwrap();
            send.finish().unwrap();
        }
        conn.closed().await;
    });
    let (_endpoint, conn) = connect(addr, identity.certificate_der()).await?;
    let revoked = request::<_, serde_json::Value>(&conn, &serde_json::json!({})).await;
    assert!(is_revoked(&revoked.unwrap_err()));
    // Any other refusal reaches the caller as an ordinary reply.
    let other: serde_json::Value = request(&conn, &serde_json::json!({})).await?;
    assert_eq!(other["reason"], "closed");
    conn.close(0u32.into(), b"test done");
    tokio::time::timeout(Duration::from_secs(3), task).await??;
    Ok(())
}

#[test]
fn decode_reply_ignores_tagged_and_unrelated_replies() {
    let tagged = serde_json::json!({"type":"pair_refused","ok":false,"reason":"revoked"});
    assert!(decode_reply::<serde_json::Value>(tagged).is_ok());
    let accepted = serde_json::json!({"ok":true,"reason":"revoked"});
    assert!(decode_reply::<serde_json::Value>(accepted).is_ok());
}

#[tokio::test]
async fn stream_refusal_retries_once_without_the_new_fields() -> anyhow::Result<()> {
    let identity = mss_transport::ServerIdentity::generate()?;
    let endpoint = mss_transport::bind_server("127.0.0.1:0".parse()?, &identity)?;
    let (client, peer) = tokio::join!(
        mss_transport::connect(endpoint.local_addr()?, identity.certificate_der()),
        async { endpoint.accept().await.unwrap().await },
    );
    let (_client, connection) = client?;
    let peer = peer?;
    let full = serde_json::json!({"version":1,"action":{"type":"stream","capabilities":{
        "video_transport":"udp","recovery_codecs":["h264"],"frame_cap":"single","pacing":true,"fec":true
    }}});
    let older =
        serde_json::json!({"version":1,"action":{"type":"stream","capabilities":{"fec":true}}});
    let refusal = serde_json::json!({"ok":false,"message":"unknown field `video_transport`"});
    let serve = async {
        for expected in [&full, &older] {
            let (mut tx, mut rx) = peer.accept_bi().await?;
            let request: serde_json::Value = mss_transport::read_json(&mut rx).await?;
            assert_eq!(&request, expected);
            mss_transport::write_json(&mut tx, &refusal).await?;
            tx.finish()?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let request = mss_transport::request_stream(&connection, full.clone(), true);
    let (_, reply) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::try_join!(serve, request)
    })
    .await??;
    assert_eq!(reply, refusal);
    Ok(())
}
