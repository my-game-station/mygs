use mss_transport::*;
use std::time::Duration;
use tokio::{io::AsyncWriteExt, sync::watch};

fn header(epoch: u64) -> Vec<u8> {
    let mut bytes = b"AGHF\0\x01\0\0".to_vec();
    bytes.extend_from_slice(&epoch.to_be_bytes());
    bytes
}
fn frame(sequence: u64, report: &[u8]) -> Vec<u8> {
    let mut bytes = sequence.to_be_bytes().to_vec();
    bytes.push(report.len() as u8);
    bytes.extend_from_slice(report);
    bytes
}
#[tokio::test]
async fn encrypted_stream_preserves_distinct_partial_updates_in_source_order() -> anyhow::Result<()>
{
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let serving = tokio::spawn(async move {
        let connection = server.accept().await.unwrap().await.unwrap();
        let recv = connection.accept_uni().await.unwrap();
        let mut reader = NativeHidReader::new(recv, 17).await.unwrap();
        let first = reader.next().await.unwrap().unwrap();
        let second = reader.next().await.unwrap().unwrap();
        assert_eq!(first.sequence, 0);
        assert_eq!(first.report, vec![2, 0x04, 0x31]);
        assert_eq!(second.sequence, 1);
        assert_eq!(second.report, vec![2, 0x40, 0x92]);
        // A DualShock 4 output report travels the same stream.
        assert_eq!(reader.next().await.unwrap().unwrap().report, vec![5, 0x01]);
        // Keep authenticated stream alive until all reports were consumed.
        connection.close(0u32.into(), b"read");
    });
    let (_endpoint, connection) = connect(address, identity.certificate_der()).await?;
    let (_cancel, signal) = watch::channel(false);
    let (sender, worker) = open_native_hid(&connection, 17, signal).await?;
    sender.try_send(&[2, 0x04, 0x31])?;
    sender.try_send(&[2, 0x40, 0x92])?;
    sender.try_send(&[5, 0x01])?;
    assert!(sender.try_send(&[1, 0x01]).is_err());
    tokio::time::timeout(Duration::from_secs(5), serving).await??;
    sender.close();
    let _ = worker.await?;
    Ok(())
}
#[tokio::test]
async fn split_wire_frames_preserve_order_and_reject_replay() -> anyhow::Result<()> {
    let (read, mut write) = tokio::io::duplex(128);
    let producer = tokio::spawn(async move {
        let mut bytes = header(91);
        bytes.extend(frame(0, &[2, 1, 11]));
        bytes.extend(frame(1, &[2, 2, 22]));
        bytes.extend(frame(1, &[2, 2, 22]));
        for byte in bytes {
            write.write_all(&[byte]).await.unwrap();
            tokio::task::yield_now().await;
        }
    });
    let mut reader = NativeHidReader::new(read, 91).await?;
    assert_eq!(reader.next().await?.unwrap().report, [2, 1, 11]);
    assert_eq!(reader.next().await?.unwrap().report, [2, 2, 22]);
    assert!(reader.next().await.is_err());
    producer.await?;
    Ok(())
}
#[tokio::test]
async fn malformed_epoch_length_identity_and_sequence_are_rejected() -> anyhow::Result<()> {
    for (bytes, epoch) in [
        (header(9), 10),
        (b"BAD!\0\x01\0\0\0\0\0\0\0\0\0\x09".to_vec(), 9),
    ] {
        let mut slice = bytes.as_slice();
        assert!(NativeHidReader::new(&mut slice, epoch).await.is_err());
    }
    for tail in [
        frame(0, &[1, 2]),
        frame(1, &[2, 3]),
        frame(0, &[2; 65]),
        frame(0, &[2]),
    ] {
        let mut bytes = header(9);
        bytes.extend(tail);
        let mut slice = bytes.as_slice();
        let mut reader = NativeHidReader::new(&mut slice, 9).await?;
        assert!(reader.next().await.is_err());
    }
    Ok(())
}
#[tokio::test]
async fn idle_is_unbounded_but_partial_frame_has_deadline() -> anyhow::Result<()> {
    let (read, mut write) = tokio::io::duplex(128);
    write.write_all(&header(3)).await?;
    let mut reader = NativeHidReader::new(read, 3).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(40), reader.next())
            .await
            .is_err()
    );
    write.write_all(&[0]).await?;
    assert!(
        tokio::time::timeout(Duration::from_secs(3), reader.next())
            .await?
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn actual_udp_loss_and_reordering_cannot_overtake_partial_updates() -> anyhow::Result<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let proxy_address = socket.local_addr()?;
    let armed = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicUsize::new(0));
    let reordered = Arc::new(AtomicUsize::new(0));
    let (arm, drops, reorders) = (armed.clone(), dropped.clone(), reordered.clone());
    let proxy = tokio::spawn(async move {
        let mut bytes = [0u8; 65536];
        let mut client = None;
        let mut count = 0usize;
        let mut pending = None;
        loop {
            let (size, from) = socket.recv_from(&mut bytes).await.unwrap();
            if from == address {
                if let Some(client) = client {
                    socket.send_to(&bytes[..size], client).await.unwrap();
                }
            } else {
                client = Some(from);
                if arm.load(Ordering::Relaxed) {
                    count += 1;
                    if count % 7 == 3 {
                        drops.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    if count == 1 {
                        pending = Some(bytes[..size].to_vec());
                        continue;
                    }
                }
                socket.send_to(&bytes[..size], address).await.unwrap();
                if let Some(previous) = pending.take() {
                    socket.send_to(&previous, address).await.unwrap();
                    reorders.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });
    let serving = tokio::spawn(async move {
        let connection = server.accept().await.unwrap().await.unwrap();
        let recv = connection.accept_uni().await.unwrap();
        let mut reader = NativeHidReader::new(recv, 19).await.unwrap();
        for i in 0..128u64 {
            let report = reader.next().await.unwrap().unwrap();
            assert_eq!(report.sequence, i);
            // Alternating trigger/LED partial updates remain distinct and ordered.
            assert_eq!(
                report.report,
                vec![2, if i % 2 == 0 { 4 } else { 64 }, i as u8]
            );
        }
    });
    let (_endpoint, connection) = connect(proxy_address, identity.certificate_der()).await?;
    armed.store(true, Ordering::Relaxed);
    let (_cancel, signal) = watch::channel(false);
    let (sender, worker) = open_native_hid(&connection, 19, signal).await?;
    for i in 0..128u64 {
        sender.try_send(&[2, if i % 2 == 0 { 4 } else { 64 }, i as u8])?;
        // Media-like datagrams ensure the first held packet gets overtaken even
        // if Quinn coalesces several tiny stream writes into one packet.
        connection.send_datagram(bytes::Bytes::from_static(b"fixture"))?;
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    tokio::time::timeout(Duration::from_secs(6), serving).await??;
    assert!(dropped.load(Ordering::Relaxed) > 0);
    assert_eq!(reordered.load(Ordering::Relaxed), 1);
    sender.close();
    let _ = worker.await?;
    proxy.abort();
    Ok(())
}

#[tokio::test]
async fn queue_overflow_drops_the_report_and_keeps_the_stream() -> anyhow::Result<()> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let serving = tokio::spawn(async move {
        let connection = server.accept().await.unwrap().await.unwrap();
        let stream = connection.accept_uni().await.unwrap();
        let mut reader = NativeHidReader::new(stream, 7).await.unwrap();
        let mut reports = vec![];
        for _ in 0..=NATIVE_HID_QUEUE {
            reports.push(reader.next().await.unwrap().unwrap().report);
        }
        reports
    });
    let (_endpoint, connection) = connect(address, identity.certificate_der()).await?;
    let (_cancel, signal) = watch::channel(false);
    let (sender, _worker) = open_native_hid(&connection, 7, signal).await?;
    // There is no await in this loop: Tokio's worker cannot drain this queue.
    for _ in 0..NATIVE_HID_QUEUE {
        assert!(sender.try_send(&[2, 1])?);
    }
    // The host renews its whole state every 50 ms, so a dropped report is corrected.
    assert!(!sender.try_send(&[2, 2])?);
    tokio::task::yield_now().await;
    while !sender.try_send(&[2, 3])? {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let reports = tokio::time::timeout(Duration::from_secs(2), serving).await??;
    assert_eq!(reports.len(), NATIVE_HID_QUEUE + 1);
    assert!(reports[..NATIVE_HID_QUEUE].iter().all(|r| r == &[2, 1]));
    assert_eq!(reports[NATIVE_HID_QUEUE], [2, 3]);
    Ok(())
}

#[tokio::test]
async fn receiver_stop_terminates_idle_sender_without_another_report() -> anyhow::Result<()> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let serving = tokio::spawn(async move {
        let connection = server.accept().await.unwrap().await.unwrap();
        let mut recv = connection.accept_uni().await.unwrap();
        recv.stop(0u32.into()).unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
    });
    let (_endpoint, connection) = connect(address, identity.certificate_der()).await?;
    let (_cancel, signal) = watch::channel(false);
    let (_sender, worker) = open_native_hid(&connection, 7, signal).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), worker)
            .await??
            .is_err()
    );
    serving.abort();
    Ok(())
}

#[tokio::test]
async fn peer_connection_close_is_visible_for_nonfatal_disconnect_classification()
-> anyhow::Result<()> {
    let identity = ServerIdentity::generate()?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let address = server.local_addr()?;
    let serving = tokio::spawn(async move {
        let peer = server.accept().await.unwrap().await.unwrap();
        let recv = peer.accept_uni().await.unwrap();
        let _reader = NativeHidReader::new(recv, 73).await.unwrap();
        peer.close(0u32.into(), b"owner disconnected");
        server.wait_idle().await;
    });
    let (_endpoint, peer) = connect(address, identity.certificate_der()).await?;
    let (_cancel, signal) = watch::channel(false);
    let (_sender, task) = open_native_hid(&peer, 73, signal).await?;
    let result = tokio::time::timeout(Duration::from_secs(2), task).await??;
    assert!(result.is_err());
    assert!(matches!(
        peer.close_reason(),
        Some(quinn::ConnectionError::ApplicationClosed(_))
    ));
    // The runtime can distinguish whole-peer loss from an isolated STOP_SENDING
    // on a live connection, without opening any native controller/device.
    serving.await?;
    Ok(())
}
