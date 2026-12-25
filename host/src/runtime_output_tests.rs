//! Fake endpoints over loopback QUIC: the raw holder's output reaches it and nobody else.
use super::super::{open_feedback, send_feedback};
use super::*;
use crate::controller_seats::PadLane;
use mss_transport::{NativeHidReader, Reassembler, ServerIdentity, bind_server, connect};
use std::time::{Duration, Instant};

/// A host connection and the device's end of it, with both endpoints kept alive.
pub(in crate::runtime) struct Link {
    pub(in crate::runtime) server: quinn::Endpoint,
    _client: quinn::Endpoint,
    pub(in crate::runtime) host: quinn::Connection,
    pub(in crate::runtime) device: quinn::Connection,
}
pub(in crate::runtime) async fn link() -> Result<Link> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let (client, host) = tokio::join!(
        connect(server.local_addr()?, identity.certificate_der()),
        async { server.accept().await.unwrap().await.unwrap() }
    );
    let (client, device) = client?;
    Ok(Link {
        server,
        _client: client,
        host,
        device,
    })
}
fn pads(link: &Link, epoch: u64, feedback: Option<NativeFeedback>) -> AttachedPads {
    AttachedPads {
        lane: PadLane::new(epoch, "s".into()),
        session: "s".into(),
        peer: link.host.clone(),
        feedback_sequence: 0,
        native_feedback: feedback,
    }
}
const QUIET: Duration = Duration::from_millis(150);
/// The next whole datagram frame this device receives, if one comes soon.
pub(in crate::runtime) async fn frame(
    device: &quinn::Connection,
) -> Option<mss_transport::MediaFrame> {
    let mut parts = Reassembler::default();
    tokio::time::timeout(QUIET, async {
        loop {
            let data = device.read_datagram().await.ok()?;
            if let Ok(Some(frame)) = parts.push(&data, Instant::now()) {
                return Some(frame);
            }
        }
    })
    .await
    .ok()
    .flatten()
}
pub(in crate::runtime) async fn reader(
    device: &quinn::Connection,
    epoch: u64,
) -> Result<NativeHidReader<quinn::RecvStream>> {
    let stream = tokio::time::timeout(Duration::from_secs(2), device.accept_uni()).await??;
    NativeHidReader::new(stream, epoch).await
}
pub(in crate::runtime) async fn next_report(
    reader: &mut NativeHidReader<quinn::RecvStream>,
) -> Option<Vec<u8>> {
    tokio::time::timeout(QUIET, reader.next())
        .await
        .ok()
        .and_then(|r| r.ok().flatten())
        .map(|r| r.report)
}
fn report(tag: u8) -> Vec<u8> {
    let mut report = vec![0; 48];
    report[0] = 2;
    report[1] = tag;
    report
}
fn host_relay() -> Holder {
    Holder::Attached {
        device: "this-host".into(),
        epoch: 1,
    }
}

#[tokio::test]
async fn only_the_raw_holder_gets_controller_pcm_and_raw_output_as_it_moves() -> Result<()> {
    // Screen A plays with an Xbox pad; peer B holds the raw DualSense.
    let (a, b) = (link().await?, link().await?);
    let b_holder = Holder::Attached {
        device: "b".into(),
        epoch: 9,
    };
    let mut screen_writer = Some(open_feedback(&a.host, 7).await?);
    let mut attached = BTreeMap::from([(
        "b".to_owned(),
        pads(&b, 9, Some(open_feedback(&b.host, 9).await?)),
    )]);
    let mut a_raw = reader(&a.device, 7).await?;
    let mut b_raw = reader(&b.device, 9).await?;
    let mut cleanups = vec![];
    let route = PcmRoute::default();
    let pcm = vec![0x11; 960 * 8];

    route.set(pcm_target(&b_holder, Some((&a.host, 7)), &attached, None));
    route.deliver(0, &pcm);
    let got = frame(&b.device).await.expect("B gets controller PCM");
    assert_eq!(
        (got.kind, got.epoch, got.payload.len()),
        (MediaKind::ControllerAudio, 9, pcm.len())
    );
    assert!(
        frame(&a.device).await.is_none(),
        "the screen gets no controller PCM"
    );
    let (peer, writer) = raw_writer(
        &b_holder,
        (Some(&a.host), &mut screen_writer),
        &mut attached,
    )
    .expect("B's stream");
    write_raw(peer, writer, &report(1), &mut cleanups);
    assert_eq!(next_report(&mut b_raw).await, Some(report(1)));
    assert_eq!(
        next_report(&mut a_raw).await,
        None,
        "the screen gets no raw output"
    );
    let stale = Holder::Attached {
        device: "b".into(),
        epoch: 8,
    };
    assert!(pcm_target(&stale, Some((&a.host, 7)), &attached, None).is_none());
    assert!(raw_writer(&stale, (Some(&a.host), &mut screen_writer), &mut attached).is_none());

    // The raw holder moves to the host's own relay: B's writer closes before it gets more.
    let (output, mut host_rx) = DirectOutput::bounded();
    let direct = Some((host_relay(), output));
    retire_former(Some(&host_relay()), &mut attached, &mut cleanups);
    assert!(attached["b"].native_feedback.is_none());
    assert_eq!(next_report(&mut b_raw).await, None, "B's stream ended");
    route.set(pcm_target(
        &host_relay(),
        Some((&a.host, 7)),
        &attached,
        direct.as_ref(),
    ));
    route.deliver(1, &pcm);
    assert_eq!(host_rx.pcm.try_recv().ok(), Some(pcm.clone()));
    assert!(direct.as_ref().unwrap().1.send_raw(&report(2))?);
    assert_eq!(host_rx.raw.try_recv().ok(), Some(report(2)));
    assert!(
        frame(&b.device).await.is_none(),
        "B gets nothing after the move"
    );

    // Then to screen A.
    retire_former(Some(&Holder::Screen), &mut attached, &mut cleanups);
    route.set(pcm_target(
        &Holder::Screen,
        Some((&a.host, 7)),
        &attached,
        direct.as_ref(),
    ));
    route.deliver(2, &pcm);
    let got = frame(&a.device).await.expect("A gets controller PCM");
    assert_eq!((got.kind, got.epoch), (MediaKind::ControllerAudio, 7));
    let (peer, writer) = raw_writer(
        &Holder::Screen,
        (Some(&a.host), &mut screen_writer),
        &mut attached,
    )
    .unwrap();
    write_raw(peer, writer, &report(3), &mut cleanups);
    assert_eq!(next_report(&mut a_raw).await, Some(report(3)));
    assert!(
        host_rx.pcm.try_recv().is_err(),
        "the host relay gets nothing after the move"
    );
    assert!(frame(&b.device).await.is_none());
    for cleanup in cleanups {
        tokio::time::timeout(Duration::from_secs(5), cleanup).await??;
    }
    Ok(())
}

#[tokio::test]
async fn a_lost_raw_writer_is_retired_and_the_other_pads_keep_their_effects() -> Result<()> {
    let (a, b) = (link().await?, link().await?);
    let mut attached = BTreeMap::from([(
        "b".to_owned(),
        pads(&b, 9, Some(open_feedback(&b.host, 9).await?)),
    )]);
    // B's output writer goes away (its guard or relay ended the stream).
    drop(reader(&b.device, 9).await?);
    let mut cleanups = vec![];
    let b_holder = Holder::Attached {
        device: "b".into(),
        epoch: 9,
    };
    let mut no_screen = None;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (peer, writer) =
                raw_writer(&b_holder, (None, &mut no_screen), &mut attached).expect("attached");
            write_raw(peer, writer, &report(1), &mut cleanups);
            if writer.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(cleanups.len(), 1, "the lost writer drains off the lock");
    // A healthy pad on screen A still gets its typed effect.
    let rumble = myinput::Feedback::Rumble {
        strong: 100,
        weak: 50,
        duration_ms: 50,
    };
    send_feedback(&a.host, 7, &mut 0, "s", (0, 1), &rumble, None)?;
    let got = frame(&a.device).await.expect("A's rumble");
    assert_eq!((got.kind, got.epoch), (MediaKind::Feedback, 7));
    for cleanup in cleanups {
        tokio::time::timeout(Duration::from_secs(5), cleanup).await??;
    }
    Ok(())
}

#[tokio::test]
async fn a_stalled_host_relay_never_holds_up_the_session() -> Result<()> {
    // The relay reads nothing for a while (300 ms at 10 ms blocks is 30; send more).
    let (output, mut rx) = DirectOutput::bounded();
    let route = PcmRoute::default();
    let direct = (host_relay(), output);
    route.set(pcm_target(
        &host_relay(),
        None,
        &BTreeMap::new(),
        Some(&direct),
    ));
    let started = Instant::now();
    let mut kept = 0;
    for id in 0..(DIRECT_QUEUE as u64 + 20) {
        route.deliver(id, &[0; 8]);
        kept += usize::from(direct.1.send_raw(&report(id as u8))?);
    }
    assert!(started.elapsed() < Duration::from_millis(50), "never waits");
    assert_eq!(kept, DIRECT_QUEUE, "a full raw queue drops");
    let mut queued = 0;
    while rx.pcm.try_recv().is_ok() {
        queued += 1;
    }
    assert_eq!(queued, DIRECT_QUEUE, "a full PCM queue drops");
    drop(rx);
    assert!(
        direct.1.send_raw(&report(0)).is_err(),
        "a gone relay is an error"
    );
    Ok(())
}
