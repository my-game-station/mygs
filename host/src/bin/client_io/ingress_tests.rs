//! CPU-only proof that the network driver must progress while the SDL-owning
//! caller is synchronously busy. Uses the actual bounded client socket factory.
use super::super::*;
use std::{rc::Rc, sync::mpsc as std_mpsc, thread};

#[test]
fn native_client_ingress_survives_a_synchronous_presentation_stall() -> Result<()> {
    const AU_BYTES: usize = 798_107; // Largest AU in the richer long physical baseline.
    const WARM_BYTES: usize = 2 * 1024 * 1024;
    let (address_tx, address_rx) = std_mpsc::sync_channel(1);
    let (warm_tx, warm_rx) = tokio::sync::oneshot::channel();
    let (start_tx, start_rx) = tokio::sync::oneshot::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let sender = thread::spawn(move || -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let identity = ServerIdentity::generate()?;
                let endpoint = bind_server("127.0.0.1:0".parse()?, &identity)?;
                address_tx.send((endpoint.local_addr()?, identity.certificate_der().to_vec()))?;
                let peer = tokio::time::timeout(Duration::from_secs(5), endpoint.accept())
                    .await?
                    .context("fixture client missing")?
                    .await?;
                let mut warm = peer.open_uni().await?;
                warm.write_all(&vec![0x19; WARM_BYTES]).await?;
                warm.finish()?;
                warm.stopped().await?;
                warm_tx
                    .send(peer.stats().path.cwnd)
                    .map_err(|_| anyhow::anyhow!("fixture stopped"))?;
                start_rx.await?;
                let mut units = AccessUnitEncoder::default();
                for shard in units.encode(7, 123_456_789, &vec![0x57; AU_BYTES])? {
                    for packet in fragment_timed(
                        shard.kind,
                        shard.epoch,
                        shard.frame_id,
                        shard.pts_ns.unwrap(),
                        &shard.payload,
                        1200,
                    )? {
                        peer.send_datagram_wait(packet).await?;
                        tokio::task::yield_now().await;
                    }
                }
                let _ = tokio::time::timeout(Duration::from_secs(3), stop_rx).await;
                peer.close(0u32.into(), b"CPU fixture complete");
                Ok(())
            })
    });
    let runtime = client_runtime()?;
    let owner = thread::current().id();
    // Keeping an Rc across awaits also proves that the main display future does
    // not need to become Send or migrate onto the network worker threads.
    let main_thread_only = Rc::new(());
    let received = runtime.block_on(async {
        let (address, certificate) = address_rx.recv_timeout(Duration::from_secs(2))?;
        let (_endpoint, connection) = connect(address, &certificate).await?;
        let warm = connection.accept_uni().await?.read_to_end(WARM_BYTES).await?;
        ensure!(warm.len() == WARM_BYTES, "incomplete warmup");
        let cwnd = warm_rx.await?;
        assert_eq!(thread::current().id(), owner);
        assert_eq!(Rc::strong_count(&main_thread_only), 1);
        let (progress_tx,progress_rx)=std_mpsc::sync_channel(1);
        let observed=connection.clone();
        let expected_shards=AU_BYTES.div_ceil(920) as u64;
        let observer=thread::spawn(move || {
            let deadline=Instant::now()+Duration::from_millis(500);
            loop {
                let count=observed.stats().frame_rx.datagram;
                if count>=expected_shards || Instant::now()>=deadline {let _=progress_tx.send(count);break;}
                thread::sleep(Duration::from_millis(1));
            }
        });
        start_tx.send(()).map_err(|_| anyhow::anyhow!("fixture sender stopped"))?;
        // This synchronous wait additionally proves driver progress while main
        // is blocked, even if a larger OS buffer could hide scheduler starvation.
        let received_while_main_blocked=progress_rx.recv_timeout(Duration::from_secs(1))?;
        observer.join().map_err(|_|anyhow::anyhow!("fixture observer panicked"))?;
        // Models a bounded synchronous texture upload/presentation wait, without
        // creating a real window, decoder, GPU work or physical input/output.
        thread::sleep(Duration::from_millis(150));
        let mut fragments = Reassembler::default();
        let mut units = AccessUnitReassembler::default();
        let mut shards = 0;
        let result = tokio::time::timeout(Duration::from_millis(600), async {
            loop {
                let data = connection.read_datagram().await?;
                let now = Instant::now();
                if let Some(frame) = fragments.push(&data, now)? {
                    shards += 1;
                    if let Some(unit) = units.push(frame, now)? {
                        ensure!(unit.frame_id == 0 && unit.epoch == 7 && unit.pts_ns == Some(123_456_789), "AU identity changed");
                        ensure!(unit.payload == vec![0x57; AU_BYTES], "AU payload changed");
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            }
        }).await;
        connection.close(0u32.into(), b"CPU fixture complete");
        assert_eq!(thread::current().id(), owner);
        result.with_context(|| format!("native ingress lost the AU while its SDL caller stalled; received {shards}/{} shards, sender cwnd={cwnd}", AU_BYTES.div_ceil(920)))??;
        ensure!(received_while_main_blocked==expected_shards,"network driver stalled with the display owner: {received_while_main_blocked}/{expected_shards}");
        Ok::<_, anyhow::Error>(())
    });
    let _ = stop_tx.send(());
    let sent = sender
        .join()
        .map_err(|_| anyhow::anyhow!("fixture sender panicked"))?;
    received?;
    sent?;
    Ok(())
}
