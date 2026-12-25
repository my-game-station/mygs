//! Graceful session departure uses reliable control before an unreliable QUIC close.
use anyhow::{Context, Result, ensure};
use mss_transport::quinn;
use mygs_host::{Action, Reply, Request, StreamGrant};
use std::time::Duration;
/// One sentence of advice for a connection the host closed with a named reason; the code picks it.
/// connection-ended names no reason, so it has none.
pub fn advice(error: &quinn::ConnectionError) -> Option<&'static str> {
    match error {
        quinn::ConnectionError::ApplicationClosed(c) => {
            mss_transport::CloseReason::from_close(c.error_code.into_inner(), &c.reason)
                .filter(|r| *r != mss_transport::CloseReason::ConnectionEnded)
                .map(mss_transport::CloseReason::advice)
        }
        _ => None,
    }
}
/// The reason a client names for a connection that ended without a close from the host.
pub fn lost(error: &quinn::ConnectionError) -> Option<mss_transport::CloseReason> {
    matches!(
        error,
        quinn::ConnectionError::TimedOut | quinn::ConnectionError::Reset
    )
    .then_some(mss_transport::CloseReason::NetworkLost)
}
/// The end reason myclient prints. The host's own close comes first, then the video
/// watchdog, then a lost link, then a failed status request. connection-ended names no
/// reason, so it is never printed: the app shows the failed step or the old words.
pub fn end_reason(
    host_closed: Option<mss_transport::CloseReason>,
    watchdog: Option<mss_transport::CloseReason>,
    lost: Option<mss_transport::CloseReason>,
    status_failed: Option<mss_transport::CloseReason>,
) -> Option<mss_transport::CloseReason> {
    let typed = |reason: Option<mss_transport::CloseReason>| {
        reason.filter(|r| *r != mss_transport::CloseReason::ConnectionEnded)
    };
    typed(host_closed)
        .or(watchdog)
        .or(lost)
        .or(typed(status_failed))
}
pub const DISCONNECT_DEADLINE: Duration = Duration::from_secs(2);
/// Close is idempotent only with authenticated evidence of an idle host. A
/// rejected Close alone (including "no session owned") is never proof of cleanup.
pub async fn close(connection: &quinn::Connection, credential: &StreamGrant) -> Result<Reply> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let make_request = |action| Request {
            version: 1,
            credential: credential.clone(),
            action,
        };
        let reply: Reply = mss_transport::request(connection, &make_request(Action::Close)).await?;
        if reply.ok {
            return Ok(reply);
        }
        // Cleanup/ownership quarantine errors must remain failures even if a later
        // Status has no running game. Only the benign ownership rejection is retryable.
        ensure!(
            reply.message == "no session owned by this device",
            "host rejected remote game cleanup"
        );
        let mut status: Reply =
            mss_transport::request(connection, &make_request(Action::Status)).await?;
        ensure!(
            status.ok && status.running.is_none() && status.session_id.is_none(),
            "remote game closure unconfirmed; disconnect grace fallback applies"
        );
        status.message = "host confirmed no active game session".into();
        Ok(status)
    })
    .await
    .context("remote game close confirmation timed out; disconnect grace fallback applies")?
}
/// Caller only invokes this after owning a session, and skips it after successful
/// explicit Close. A failure is best effort and must not hide the playback result.
pub async fn disconnect(connection: &quinn::Connection, credential: &StreamGrant) -> Result<()> {
    let request = Request {
        version: 1,
        credential: credential.clone(),
        action: Action::Disconnect,
    };
    let reply: Reply = tokio::time::timeout(
        DISCONNECT_DEADLINE,
        mss_transport::request(connection, &request),
    )
    .await
    .context("session Disconnect acknowledgement timed out")??;
    ensure!(reply.ok, "host rejected Disconnect: {}", reply.message);
    Ok(())
}
/// The reliable stream belongs to the control session, beyond local actuator teardown.
pub struct NativeFeedbackDrain {
    task: tokio::task::JoinHandle<()>,
}
impl NativeFeedbackDrain {
    pub fn start(
        connection: quinn::Connection,
        epoch: u64,
    ) -> (Self, tokio::sync::mpsc::Receiver<Result<Vec<u8>>>) {
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        let task = tokio::spawn(async move {
            // One stream per stretch on the raw lane: the host closes it when the controller
            // moves to the typed lane and opens another when it is back on the cable.
            let error = loop {
                let stream = match connection.accept_uni().await {
                    Ok(stream) => stream,
                    Err(error) => break anyhow::Error::from(error),
                };
                let ended = async {
                    let mut reader = mss_transport::NativeHidReader::new(stream, epoch).await?;
                    while let Some(report) = reader.next().await? {
                        // Local actuators may already be neutralized. Continue draining the
                        // reliable stream until the owner receives Close/Disconnect acknowledgement.
                        let _ = tx.send(Ok(report.report)).await;
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                if let Err(error) = ended {
                    eprintln!("MyGS input: controller feedback stream ended: {error:#}");
                }
            };
            let _ = tx
                .send(Err(error.context("native reliable feedback ended")))
                .await;
        });
        (Self { task }, rx)
    }
}
impl Drop for NativeFeedbackDrain {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn end_reason_prefers_the_host_close_then_watchdog_then_lost_link_and_never_connection_ended() {
        use mss_transport::CloseReason::*;
        let end = super::end_reason;
        assert_eq!(end(Some(ConnectionEnded), None, None, None), None);
        assert_eq!(end(None, None, None, Some(ConnectionEnded)), None);
        assert_eq!(
            end(Some(ConnectionEnded), None, None, Some(ConnectionEnded)),
            None
        );
        assert_eq!(
            end(Some(ConnectionEnded), None, Some(NetworkLost), None),
            Some(NetworkLost)
        );
        assert_eq!(
            end(None, None, Some(NetworkLost), Some(StreamFailed)),
            Some(NetworkLost)
        );
        assert_eq!(
            end(
                None,
                Some(NoVideoPackets),
                Some(NetworkLost),
                Some(StreamFailed)
            ),
            Some(NoVideoPackets)
        );
        assert_eq!(
            end(
                Some(GameEnded),
                Some(NoVideoPackets),
                Some(NetworkLost),
                Some(StreamFailed)
            ),
            Some(GameEnded)
        );
        assert_eq!(
            end(None, None, None, Some(StreamFailed)),
            Some(StreamFailed)
        );
    }
    #[test]
    fn advice_follows_the_code_and_falls_back_to_old_host_text() {
        let closed = |code: u32, reason: &'static [u8]| {
            quinn::ConnectionError::ApplicationClosed(quinn::ApplicationClose {
                error_code: code.into(),
                reason: reason.into(),
            })
        };
        let r = mss_transport::CloseReason::DecoderFailed;
        assert_eq!(super::advice(&closed(r.code(), b"")), Some(r.advice()));
        let r = mss_transport::CloseReason::GameEnded;
        assert_eq!(super::advice(&closed(0, r.text())), Some(r.advice()));
        assert_eq!(super::advice(&closed(0, b"continued on Phone")), None);
        // No typed reason: no advice, as for an untyped close before.
        assert_eq!(super::advice(&closed(13, b"viewing ended")), None);
        assert_eq!(super::advice(&closed(0, b"connection ended")), None);
        assert_eq!(super::advice(&quinn::ConnectionError::TimedOut), None);
        let lost = Some(mss_transport::CloseReason::NetworkLost);
        assert_eq!(super::lost(&quinn::ConnectionError::TimedOut), lost);
        assert_eq!(super::lost(&quinn::ConnectionError::Reset), lost);
        assert_eq!(super::lost(&closed(1, b"game ended")), None);
        assert_eq!(super::lost(&quinn::ConnectionError::LocallyClosed), None);
    }
    use super::*;
    use mss_transport::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    /// Real encrypted control fixture: GUI Close, then receiver Close on its retained
    /// connection. The latter is rejected by ownership but authenticated idle Status
    /// confirms teardown. No game/media/controller or operator profile is involved.
    async fn close_fixture(initially_running: bool, remains_running: bool) -> Result<()> {
        let link = super::super::link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let retained_peer = peer.clone();
        let credential = StreamGrant {
            device: "fixture".into(),
            token: "a".repeat(64),
        };
        let expected = credential.clone();
        let serving = tokio::spawn(async move {
            let count = if initially_running { 3 } else { 2 };
            for index in 0..count {
                let (mut send, mut receive) = peer.accept_bi().await?;
                let request: Request = read_json(&mut receive).await?;
                ensure!(
                    request.credential.device == expected.device
                        && request.credential.token == expected.token,
                    "fixture authentication mismatch"
                );
                let is_status = index == count - 1;
                ensure!(
                    if is_status {
                        matches!(request.action, Action::Status)
                    } else {
                        matches!(request.action, Action::Close)
                    },
                    "unexpected action"
                );
                let acknowledged = is_status || (initially_running && index == 0);
                let reply: Reply = serde_json::from_value(serde_json::json!({
                    "ok": acknowledged, "message": if acknowledged { "ok" } else { "no session owned by this device" },
                    "games": [], "running": if remains_running { Some("other-game") } else { None }, "session_id": if remains_running { Some("other-session") } else { None }
                }))?;
                write_json(&mut send, &reply).await?;
                send.finish()?;
            }
            Ok::<_, anyhow::Error>(())
        });
        if initially_running {
            ensure!(
                close(&connection, &credential).await?.ok,
                "first GUI close failed"
            );
        }
        let result = close(&connection, &credential).await;
        ensure!(
            result.is_err() == remains_running,
            "unconfirmed active session accepted or idle session rejected"
        );
        serving.await??;
        connection.close(0u32.into(), b"done");
        retained_peer.close(0u32.into(), b"done");
        Ok(())
    }
    #[tokio::test]
    async fn gui_close_then_receiver_close_is_confirmed_idempotently() -> Result<()> {
        close_fixture(true, false).await
    }
    #[tokio::test]
    async fn naturally_ended_host_session_is_confirmed_idle() -> Result<()> {
        close_fixture(false, false).await
    }
    #[tokio::test]
    async fn rejected_close_with_active_status_is_not_success() -> Result<()> {
        close_fixture(false, true).await
    }
    #[tokio::test]
    async fn cleanup_quarantine_failure_cannot_be_reclassified_as_idle() -> Result<()> {
        let link = super::super::link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let retained_peer = peer.clone();
        let serving = tokio::spawn(async move {
            let (mut send, mut receive) = peer.accept_bi().await?;
            let request: Request = read_json(&mut receive).await?;
            ensure!(matches!(request.action, Action::Close), "expected Close");
            let reply: Reply = serde_json::from_value(
                serde_json::json!({"ok":false,"message":"ownership cleanup quarantined","games":[],"running":null,"session_id":null}),
            )?;
            write_json(&mut send, &reply).await?;
            send.finish()?;
            ensure!(
                tokio::time::timeout(Duration::from_millis(100), peer.accept_bi())
                    .await
                    .is_err(),
                "cleanup failure unexpectedly queried Status"
            );
            Ok::<_, anyhow::Error>(())
        });
        let credential = StreamGrant {
            device: "fixture".into(),
            token: "a".repeat(64),
        };
        ensure!(
            close(&connection, &credential).await.is_err(),
            "quarantined cleanup claimed success"
        );
        serving.await??;
        connection.close(0u32.into(), b"done");
        retained_peer.close(0u32.into(), b"done");
        Ok(())
    }
    #[tokio::test]
    async fn disconnected_transport_cannot_confirm_close() -> Result<()> {
        let link = super::super::link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        connection.close(0u32.into(), b"fixture disconnect");
        let credential = StreamGrant {
            device: "fixture".into(),
            token: "a".repeat(64),
        };
        ensure!(
            close(&connection, &credential).await.is_err(),
            "closed transport claimed cleanup"
        );
        peer.close(0u32.into(), b"done");
        Ok(())
    }
    #[tokio::test]
    async fn native_feedback_keeps_host_lease_alive_after_local_output_ends_until_control_ack()
    -> Result<()> {
        let link = super::super::link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let (lifetime, mut output) = NativeFeedbackDrain::start(connection.clone(), 7);
        let (cancel, cancelled) = tokio::sync::watch::channel(false);
        let (sender, writer) = open_native_hid(&peer, 7, cancelled).await?;
        sender.try_send(&[2, 0])?;
        assert_eq!(output.recv().await.context("report")??, vec![2, 0]);
        drop(output); // physical output is already neutralized; control Close still pending
        sender.try_send(&[2, 1])?;
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(
            !writer.is_finished(),
            "local output retirement closed host lease before Close acknowledgement"
        );
        sender.try_send(&[2, 2])?;
        cancel.send(true)?; // host's acknowledged Close retires its own sender
        writer.await??;
        drop(lifetime);
        connection.close(0u32.into(), b"done");
        peer.close(0u32.into(), b"done");
        Ok(())
    }
    /// The host closes the raw lane's stream when its controller moves to the typed lane,
    /// and opens a new one when it is back on the cable: neither ends the session.
    #[tokio::test]
    async fn a_native_feedback_stream_opened_after_the_first_ended_is_accepted() -> Result<()> {
        let link = super::super::link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let (_lifetime, mut output) = NativeFeedbackDrain::start(connection.clone(), 7);
        for (round, retire) in [(0u8, true), (1, true), (2, false)] {
            let (cancel, cancelled) = tokio::sync::watch::channel(false);
            let (sender, writer) = open_native_hid(&peer, 7, cancelled).await?;
            sender.try_send(&[2, round])?;
            let report = tokio::time::timeout(Duration::from_secs(2), output.recv()).await?;
            assert_eq!(report.context("report")??, vec![2, round]);
            if retire {
                // As `retire_native_feedback` does on a lane change.
                sender.close();
                cancel.send(true)?;
                writer.await??;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert!(
                output.try_recv().is_err(),
                "a closed stream is not an error"
            );
        }
        connection.close(0u32.into(), b"done");
        peer.close(0u32.into(), b"done");
        Ok(())
    }
    #[tokio::test]
    async fn encrypted_disconnect_ack_starts_grace_with_udp_loss_before_transport_close()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let identity = ServerIdentity::load_or_create(directory.path())?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let target = server.local_addr()?;
        let proxy = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let address = proxy.local_addr()?;
        let drops = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let remaining = drops.clone();
        let observed = dropped.clone();
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let forwarding = tokio::spawn(async move {
            let mut client = None;
            let mut packet = vec![0; 65536];
            loop {
                tokio::select! {
                    _=&mut stopped=>break,
                    incoming=proxy.recv_from(&mut packet)=>{
                        let (size,peer)=incoming?;
                        let destination=if peer==target {client} else {
                            client=Some(peer);
                            if remaining.compare_exchange(1,0,Ordering::SeqCst,Ordering::SeqCst).is_ok(){observed.fetch_add(1,Ordering::SeqCst);continue;}
                            Some(target)
                        };
                        if let Some(destination)=destination {proxy.send_to(&packet[..size],destination).await?;}
                    }
                }
            }
            Ok::<(), std::io::Error>(())
        });
        let accepting = async {
            server
                .accept()
                .await
                .context("missing peer")?
                .await
                .map_err(anyhow::Error::from)
        };
        let (client, peer) = tokio::join!(connect(address, identity.certificate_der()), accepting);
        let (client_endpoint, connection) = client?;
        let peer = peer?;
        let live_peer = peer.clone();
        let credential = StreamGrant {
            device: "owned-fixture".into(),
            token: "ab".repeat(32),
        };
        let expected = credential.clone();
        let serving = tokio::spawn(async move {
            let (mut send, mut receive) = peer.accept_bi().await?;
            let request: Request = read_json(&mut receive).await?;
            ensure!(
                request.version == 1 && matches!(request.action, Action::Disconnect),
                "unexpected control action"
            );
            ensure!(
                request.credential.device == expected.device
                    && request.credential.token == expected.token,
                "fixture credential mismatch"
            );
            let mut state = mss_session::SessionState::new(Duration::from_millis(120));
            state.start("fixture".into(), expected.device.clone())?;
            state.disconnect(&expected.device, std::time::Instant::now());
            write_json(
                &mut send,
                &Reply {
                    server_capabilities: None,
                    error: None,
                    settings: None,
                    ok: true,
                    message: "disconnected".into(),
                    session_end: None,
                    games: vec![],
                    running: Some("fixture".into()),
                    session_id: None,
                    video: None,
                    media_udp: None,
                    wake_interfaces: None,
                    quiet_while_streaming: None,
                    input_capabilities: None,
                    session_error: None,
                    service_notice: None,
                    audio_codec: None,
                    audio_channels: None,
                    capture_clock: None,
                    capture: None,
                    adaptive_bitrate: None,
                    source_hdr: None,
                    hdr_metadata: None,
                    codec_reason: None,
                    audio_delay_samples: None,
                    media_epoch: None,
                    role: None,
                    audio_frame_ms: None,
                    audio_off: None,
                    controller_identity: None,
                    emulators: vec![],
                    reach: vec![],
                    reach_names: vec![],
                    media_state: None,
                    running_fps: None,
                },
            )
            .await?;
            send.finish()?;
            tokio::time::sleep(Duration::from_millis(180)).await;
            ensure!(
                peer.close_reason().is_none(),
                "transport closed before reliable grace proof"
            );
            ensure!(
                state.should_close(std::time::Instant::now()),
                "acknowledged Disconnect did not advance grace"
            );
            Ok::<(), anyhow::Error>(())
        });
        // Finish handshake ACK traffic, then lose the next application flight.
        tokio::time::sleep(Duration::from_millis(100)).await;
        drops.store(1, Ordering::SeqCst);
        disconnect(&connection, &credential).await?;
        serving.await??;
        ensure!(
            dropped.load(Ordering::SeqCst) == 1,
            "fixture did not exercise packet loss"
        );
        ensure!(
            connection.close_reason().is_none(),
            "client closed before grace acknowledgement"
        );
        ensure!(
            live_peer.close_reason().is_none(),
            "server transport did not remain alive"
        );
        live_peer.close(0u32.into(), b"test complete");
        connection.close(0u32.into(), b"test complete");
        client_endpoint.close(0u32.into(), b"test complete");
        server.close(0u32.into(), b"test complete");
        let _ = stop.send(());
        forwarding.await??;
        Ok(())
    }
    #[tokio::test]
    async fn absent_disconnect_ack_is_bounded_without_replacing_primary_session_result()
    -> Result<()> {
        let link = super::super::link().await?;
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let waiting = tokio::spawn(async move {
            let (_send, mut receive) = peer.accept_bi().await?;
            let _: Request = read_json(&mut receive).await?;
            std::future::pending::<Result<()>>().await
        });
        let credential = StreamGrant {
            device: "fixture".into(),
            token: "ab".repeat(32),
        };
        let result =
            tokio::time::timeout(Duration::from_secs(3), disconnect(&connection, &credential))
                .await?;
        ensure!(
            result
                .err()
                .context("missing acknowledgement unexpectedly succeeded")?
                .to_string()
                .contains("acknowledgement timed out"),
            "disconnect did not use bounded timeout"
        );
        waiting.abort();
        let _ = waiting.await;
        connection.close(0u32.into(), b"done");
        link.client.close(0u32.into(), b"done");
        link.server.close(0u32.into(), b"done");
        Ok(())
    }
}
