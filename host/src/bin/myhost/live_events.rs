//! A single reliable event stream for the current screen attachment.
use crate::{Host, attachments};
use mss_transport::{quinn, write_event_json, write_json};
use mygs_host::{Reply, StreamFormat};
use mygs_store_contract::codes;
use serde_json::json;
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::sync::{Mutex, MutexGuard, mpsc, oneshot};

const EVENT_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Subscription {
    connection: usize,
    stream: quinn::StreamId,
    events: mpsc::Sender<Event>,
    // Dropping the subscription also interrupts a write stuck on flow control.
    _cancel: oneshot::Sender<()>,
}

impl crate::ManagementState {
    /// The session event stream, while `connection` has it open.
    pub(super) fn events_for(&self, connection: usize) -> Option<&Subscription> {
        self.live_events
            .as_ref()
            .filter(|events| events.is_for(connection))
    }
}

pub(super) fn owns_session(h: &Host, connection: usize, device: &str) -> bool {
    h.owner_connection == Some(connection)
        && h.supervisor.owner() == Some(device)
        && attachments::running_session(h).is_some()
        && h.session_client(device).is_some()
}

pub(super) fn not_playing() -> Reply {
    refusal(codes::NOT_PLAYING, "No game is running in this session")
}

struct Event {
    body: serde_json::Value,
    written: oneshot::Sender<()>,
}

impl Subscription {
    pub(super) fn is_for(&self, connection: usize) -> bool {
        self.connection == connection && !self.events.is_closed()
    }

    /// Publication commits to this attachment's bounded writer. Delivery waits
    /// for the writer to hand the frame to QUIC.
    pub(super) fn publish(&self, format: StreamFormat) -> anyhow::Result<oneshot::Receiver<()>> {
        self.publish_value(serde_json::to_value(format)?)
    }

    /// Any session event (`capture.status`); the writer keeps them in order with formats.
    pub(super) fn publish_value(
        &self,
        body: serde_json::Value,
    ) -> anyhow::Result<oneshot::Receiver<()>> {
        let (written, receipt) = oneshot::channel();
        self.events
            .try_send(Event { body, written })
            .map_err(|_| anyhow::anyhow!("session event writer unavailable"))?;
        Ok(receipt)
    }
}

pub(super) fn refusal(code: &str, message: &str) -> Reply {
    Reply {
        message: message.into(),
        error: Some(json!({
            "category": codes::category(code).unwrap_or(mygs_store_contract::ErrorCategory::Internal),
            "code": code,
            "message": message,
        })),
        ..Reply::default()
    }
}

/// Install under the host lock. The task owns all network IO.
pub(super) fn subscribe(
    host: &Arc<Mutex<Host>>,
    mut h: MutexGuard<'_, Host>,
    connection: usize,
    send: quinn::SendStream,
) {
    let stream = send.id();
    let (events, recv) = mpsc::channel(1);
    let (cancel, cancelled) = oneshot::channel();
    let subscription = Some(Subscription {
        connection,
        stream,
        events,
        _cancel: cancel,
    });
    // A screen staged by Play here keeps its events aside until it leads (`switch_worker`).
    if super::switch_worker::staged(&h, connection) {
        h.management.switch_events = subscription;
    } else {
        h.management.live_events = subscription;
    }
    drop(h);
    tokio::spawn(write_events(
        Arc::downgrade(host),
        connection,
        send,
        recv,
        cancelled,
    ));
}

async fn write_events(
    host: Weak<Mutex<Host>>,
    connection: usize,
    mut send: quinn::SendStream,
    mut recv: mpsc::Receiver<Event>,
    cancelled: oneshot::Receiver<()>,
) {
    let stream = send.id();
    let stopped = send.stopped();
    let mut writing = true;
    let result = tokio::select! {
        biased;
        _ = cancelled => Ok(()),
        _ = stopped => Ok(()),
        result = async {
            let reply = Reply { ok: true, message: "ok".into(), ..Reply::default() };
            write_json(&mut send, &reply).await?;
            writing = false;
            while let Some(event) = recv.recv().await {
                writing = true;
                tokio::time::timeout(EVENT_WRITE_TIMEOUT, write_event_json(&mut send, &event.body)).await??;
                writing = false;
                let _ = event.written.send(());
            }
            Ok::<_, anyhow::Error>(())
        } => result,
    };
    if result.is_ok() && !writing {
        let _ = send.finish();
    } else {
        // A cancelled or timed-out frame might have written only its prefix.
        let _ = send.reset(0u32.into());
    }
    drop(recv);
    if let Some(host) = host.upgrade() {
        let mut h = host.lock().await;
        let ours = |subscription: &Option<Subscription>| {
            subscription.as_ref().is_some_and(|subscription| {
                subscription.connection == connection && subscription.stream == stream
            })
        };
        if ours(&h.management.live_events) {
            h.management.live_events = None;
        }
        if ours(&h.management.switch_events) {
            h.management.switch_events = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use serde_json::json;

    fn request(credential: &StreamGrant, action: Action) -> Request {
        Request {
            version: 1,
            credential: credential.clone(),
            action,
        }
    }

    async fn ask(
        peer: &quinn::Connection,
        credential: &StreamGrant,
        action: Action,
    ) -> Result<Reply> {
        mss_transport::request(peer, &request(credential, action)).await
    }

    async fn subscribe(
        peer: &quinn::Connection,
        credential: &StreamGrant,
    ) -> Result<(Reply, quinn::RecvStream)> {
        let (mut send, mut recv) = peer.open_bi().await?;
        write_json(&mut send, &request(credential, Action::SessionEvents {})).await?;
        send.finish()?;
        let reply = read_json(&mut recv).await?;
        Ok((reply, recv))
    }

    fn assert_not_playing(reply: Reply) {
        assert!(!reply.ok);
        let error = reply.error.unwrap();
        assert_eq!(error["code"], "not-playing");
        assert_eq!(error["category"], "conflict");
    }

    async fn assert_ended(mut recv: quinn::RecvStream) -> Result<()> {
        assert!(
            tokio::time::timeout(Duration::from_secs(2), recv.read_chunk(1, true))
                .await??
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn session_live_events_are_owner_bound_and_survive_idle() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let profile = directory.path().join("identity");
        let identity = ServerIdentity::load_or_create(&profile)?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let credential = StreamGrant {
            device: identity.fingerprint(),
            token: String::new(),
        };
        let mut fixture = Host::fixture(profile);
        crate::group_sync::fixture::add(&mut fixture, &identity, "fixture");
        let host = Arc::new(Mutex::new(fixture));

        let mut serving = tokio::task::JoinSet::new();
        let (owner, owner_id) = {
            let (client, incoming) = tokio::join!(
                connect_as(server.local_addr()?, identity.certificate_der(), &identity),
                async { server.accept().await.unwrap().await },
            );
            let incoming = incoming?;
            let id = incoming.stable_id();
            serving.spawn(serve_connection(host.clone(), incoming));
            (client?, id)
        };
        let (other, _) = tokio::join!(
            connect_as(server.local_addr()?, identity.certificate_der(), &identity),
            async {
                let incoming = server.accept().await.unwrap().await.unwrap();
                serving.spawn(serve_connection(host.clone(), incoming));
            },
        );
        let (_owner_endpoint, owner) = owner;
        let (_other_endpoint, other) = other?;
        let apply = || Action::SessionSettingsApply {
            values: serde_json::Map::from_iter([("display.fps".into(), json!(30))]),
        };
        assert_not_playing(ask(&owner, &credential, apply()).await?);
        assert_not_playing(subscribe(&owner, &credential).await?.0);
        {
            let mut h = host.lock().await;
            h.supervisor
                .start("fixture-game".into(), credential.device.clone())?;
            h.management.fixture_session = Some("s1".into());
            h.owner_connection = Some(owner_id);
        }

        assert_not_playing(subscribe(&other, &credential).await?.0);
        assert_not_playing(ask(&owner, &credential, apply()).await?);
        let identity = host
            .lock()
            .await
            .management
            .clients
            .remove(&credential.device)
            .unwrap();
        assert_not_playing(subscribe(&owner, &credential).await?.0);
        host.lock()
            .await
            .management
            .clients
            .insert(credential.device.clone(), identity);
        let (reply, old) = subscribe(&owner, &credential).await?;
        assert!(reply.ok, "{}", reply.message);
        let (reply, mut events) = subscribe(&owner, &credential).await?;
        assert!(reply.ok, "{}", reply.message);
        assert_ended(old).await?;

        let reader = tokio::spawn(async move {
            let result = read_event_json::<StreamFormat>(&mut events).await;
            (result, events)
        });
        tokio::task::yield_now().await;
        let status = ask(&owner, &credential, Action::Status).await?;
        assert!(status.ok);
        assert!(
            status
                .server_capabilities
                .unwrap()
                .contains(&crate::live_apply::CAPABILITY.into())
        );
        tokio::time::pause();
        for _ in 0..=CONTROL_TIMEOUT.as_secs() {
            tokio::time::advance(Duration::from_secs(1)).await;
            // Let real loopback keepalives and ACKs run between virtual advances.
            tokio::time::resume();
            tokio::time::sleep(Duration::from_millis(2)).await;
            tokio::time::pause();
        }
        tokio::time::resume();
        assert!(!reader.is_finished());
        {
            let h = host.lock().await;
            let _receipt = h
                .management
                .live_events
                .as_ref()
                .unwrap()
                .publish(StreamFormat {
                    epoch: 4,
                    width: 2560,
                    height: 1440,
                    fps: 30,
                    codec: None,
                    hdr: None,
                })?;
        }
        let (event, events) = tokio::time::timeout(Duration::from_secs(2), reader).await??;
        let event = event?;
        assert_eq!(
            (event.epoch, event.width, event.height, event.fps),
            (4, 2560, 1440, 30)
        );

        assert!(
            ask(
                &other,
                &credential,
                Action::Resume {
                    controller_identity: None
                }
            )
            .await?
            .ok
        );
        assert_ended(events).await?;
        assert_not_playing(subscribe(&owner, &credential).await?.0);
        assert_not_playing(ask(&owner, &credential, apply()).await?);

        let (reply, events) = subscribe(&other, &credential).await?;
        assert!(reply.ok, "{}", reply.message);
        assert!(ask(&other, &credential, Action::Disconnect).await?.ok);
        assert_ended(events).await?;
        assert_not_playing(subscribe(&other, &credential).await?.0);

        assert!(
            ask(
                &other,
                &credential,
                Action::Resume {
                    controller_identity: None
                }
            )
            .await?
            .ok
        );
        let (reply, mut events) = subscribe(&other, &credential).await?;
        assert!(reply.ok, "{}", reply.message);
        events.stop(0u32.into())?;
        tokio::time::timeout(Duration::from_secs(2), async {
            while host.lock().await.management.live_events.is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let (reply, events) = subscribe(&other, &credential).await?;
        assert!(reply.ok, "{}", reply.message);
        assert!(ask(&other, &credential, Action::Close).await?.ok);
        assert_ended(events).await?;
        assert_not_playing(ask(&other, &credential, apply()).await?);

        owner.close(0u32.into(), b"fixture complete");
        other.close(0u32.into(), b"fixture complete");
        while serving.join_next().await.is_some() {}
        Ok(())
    }
}
