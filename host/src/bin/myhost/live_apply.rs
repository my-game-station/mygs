//! The authenticated screen's live transaction, serialized per host.
use super::{Host, ManagementState, live_events};
use anyhow::{Context, Result, ensure};
use mss_capture::{ApplyError, OutputMode, PendingApply, SessionChannel};
use mss_media::VideoConfig;
use mss_transport::{quinn, write_json};
use mygs_host::{
    Reply, StreamTarget,
    launch_resolver::RuntimeContext,
    live_settings::{self, Layer, LiveContext, LiveFailure, LivePorts, LiveResult, SessionEnded},
    runtime::RunningGame,
};
use mygs_store_contract::codes;
use serde_json::{Map, Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

pub const CAPABILITY: &str = "session-live-v1";

pub(super) async fn dispatch(
    host: &Arc<Mutex<Host>>,
    h: MutexGuard<'_, Host>,
    peer: &quinn::Connection,
    device: &str,
    values: Map<String, Value>,
    send: quinn::SendStream,
) -> Result<()> {
    if let Some(codec) = super::codec_change::requested(&values) {
        return super::codec_change::dispatch(host, h, peer, device, codec, send).await;
    }
    if let Some(value) = super::game_follow::resolution_request(&h, peer, device, &values) {
        drop(h);
        tokio::spawn(super::game_follow::respond_resolution(
            host.clone(),
            value,
            send,
        ));
        return Ok(());
    }
    if let Some(fps) = super::game_follow::fps_request(&h, peer, device, &values) {
        drop(h);
        tokio::spawn(super::game_follow::respond_fps(host.clone(), fps, send));
        return Ok(());
    }
    let worker = Worker::admit(host, &h, peer, device);
    drop(h);
    match worker {
        Ok(worker) => {
            tokio::spawn(worker.respond(values, send));
            Ok(())
        }
        Err(failure) => write_result(send, Err(failure), false).await,
    }
}

struct Screen {
    peer: quinn::Connection,
    device: String,
    instance: String,
    attachment: String,
}

impl Screen {
    fn matches(&self, h: &Host) -> bool {
        let connection = self.peer.stable_id();
        let attachment_matches = h.running.as_ref().is_some_and(|running| {
            running.session_id == self.attachment && running.attachment_on(connection)
        });
        #[cfg(test)]
        let attachment_matches = attachment_matches
            || h.management.fixture_session.as_deref() == Some(self.attachment.as_str());
        !h.management.stopping
            && self.peer.close_reason().is_none()
            && h.connection_authorized(&self.device)
            && live_events::owns_session(h, connection, &self.device)
            && super::attachments::running_session(h) == Some(self.instance.as_str())
            && attachment_matches
    }
}

struct Worker {
    host: Arc<Mutex<Host>>,
    _slot: OwnedMutexGuard<()>,
    screen: Screen,
    runtime: RuntimeContext,
    generation: u64,
    producer: SessionChannel,
    producer_generation: u64,
    context: LiveContext,
    video: VideoConfig,
    ticket: u64,
    recovering: bool,
}

fn not_playing() -> LiveFailure {
    LiveFailure::new(codes::NOT_PLAYING, None)
}

impl Worker {
    fn admit(
        host: &Arc<Mutex<Host>>,
        h: &Host,
        peer: &quinn::Connection,
        device: &str,
    ) -> Result<Self, LiveFailure> {
        let connection = peer.stable_id();
        if !live_events::owns_session(h, connection, device)
            || h.management.events_for(connection).is_none()
        {
            return Err(not_playing());
        }
        let running = h
            .running
            .as_ref()
            .filter(|running| running.attachment_on(connection))
            .ok_or_else(not_playing)?;
        let slot = h
            .management
            .live_apply_slot
            .clone()
            .try_lock_owned()
            .map_err(|_| LiveFailure::new(codes::BUSY, None))?;
        let (context, producer, producer_generation) = running
            .live_context(h.management.live_display)
            .ok_or_else(|| LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Source)))?;
        if running.live_producer_blocked(producer_generation) {
            return Err(LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Capture)));
        }
        let runtime = h
            .management
            .runtime_context
            .clone()
            .ok_or_else(not_playing)?;
        let video = h.management.video.clone().ok_or_else(not_playing)?;
        Ok(Self {
            host: host.clone(),
            _slot: slot,
            screen: Screen {
                peer: peer.clone(),
                device: device.to_owned(),
                instance: running.instance_id.clone(),
                attachment: running.session_id.clone(),
            },
            runtime,
            generation: h.management.generation,
            producer,
            producer_generation,
            context,
            video,
            ticket: 0,
            recovering: false,
        })
    }

    async fn respond(mut self, values: Map<String, Value>, send: quinn::SendStream) {
        let result = self.run(values).await;
        let _ = write_result(send, result, self.recovering).await;
    }

    async fn run(&mut self, values: Map<String, Value>) -> Result<LiveResult, LiveFailure> {
        let (ticket, plan) =
            live_settings::prepare_stream(&self.runtime, self.generation, self.context, values)
                .await?;
        self.ticket = ticket;
        live_settings::run(plan, self).await
    }

    fn current_running<'a>(&self, h: &'a mut Host) -> Result<&'a mut RunningGame> {
        ensure!(self.screen.matches(h), SessionEnded);
        Ok(h.running.as_mut().expect("matching running game"))
    }
}

impl LivePorts for Worker {
    fn begin_apply(&self, values: Map<String, Value>) -> Result<PendingApply, ApplyError> {
        self.producer
            .begin_apply_for(self.producer_generation, values)
    }

    async fn dispatch(&self, values: Map<String, Value>) -> Result<PendingApply, ApplyError> {
        let h = self.host.lock().await;
        if !self.screen.matches(&h) {
            return Err(ApplyError::Unavailable);
        }
        self.begin_apply(values)
    }

    fn current(&self) -> bool {
        self.host.try_lock().is_ok_and(|h| self.screen.matches(&h))
    }

    async fn is_current(&self) -> bool {
        let h = self.host.lock().await;
        self.screen.matches(&h)
    }

    async fn restart_media(&mut self, mode: OutputMode) -> Result<()> {
        let mut pending = {
            let mut h = self.host.lock().await;
            ensure!(
                self.producer.live_generation() == Some(self.producer_generation),
                "live producer changed"
            );
            self.current_running(&mut h)?
                .begin_live_media(&video_mode(self.video.clone(), mode))?
        };
        let format = pending.ready().await;
        let (written, previous) = {
            let mut h = self.host.lock().await;
            ensure!(
                self.producer.live_generation() == Some(self.producer_generation),
                "live producer changed"
            );
            publish_ready(&mut h, &self.screen, format, mode)?
        };
        previous
            .finish(
                &self.host,
                |h| self.screen.matches(h),
                pending.release_after_format(written),
            )
            .await
    }

    async fn output_failed(&mut self) {
        let mut h = self.host.lock().await;
        self.recovering = self.screen.matches(&h);
        // The same game may already have a different screen. Keep the producer
        // fence with that game, and only recover the attachment that failed.
        if let Some(running) = h
            .running
            .as_mut()
            .filter(|running| running.instance_id == self.screen.instance)
        {
            running.block_live_producer(self.producer_generation);
            if self.recovering {
                running.fail_live_media();
            }
        }
    }

    async fn save(&mut self, result: &LiveResult) -> Result<()> {
        if !self.is_current().await {
            return Err(SessionEnded.into());
        }
        live_settings::save_stream(&self.runtime, self.generation, self.ticket, result).await
    }
}

fn publish_ready(
    h: &mut Host,
    screen: &Screen,
    format: Result<mygs_host::StreamFormat>,
    mode: OutputMode,
) -> Result<(tokio::sync::oneshot::Receiver<()>, ModeUpdate)> {
    let format = format?;
    ensure!(screen.matches(h), SessionEnded);
    let update = ModeUpdate::new(&h.management, mode)?;
    let subscription = h
        .management
        .events_for(screen.peer.stable_id())
        .context("session event stream ended")?;
    let written = subscription.publish(format)?;
    if let Some(running) = h.running.as_mut() {
        running.accept_live_media(format);
    }
    Ok((written, update.commit(&mut h.management)))
}

pub(super) fn video_mode(mut video: VideoConfig, mode: OutputMode) -> VideoConfig {
    video.width = mode.width;
    video.height = mode.height;
    video.fps = mode.fps;
    video
}

pub(super) struct ModeUpdate {
    session: Option<mygs_host::HostConfig>,
    target: Option<StreamTarget>,
    source_output_changed: bool,
    video: Option<VideoConfig>,
}

impl ModeUpdate {
    // Both live settings and Follow publish before releasing the new capture.
    // A failed delivery must never undo a subsequent screen's configuration.
    pub(super) async fn finish(
        self,
        host: &Mutex<Host>,
        current: impl FnOnce(&mut Host) -> bool,
        delivery: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let result = delivery.await;
        if result.is_err() {
            let mut h = host.lock().await;
            if current(&mut h) {
                self.commit(&mut h.management);
            }
        }
        result
    }

    pub(super) fn new(management: &ManagementState, mode: OutputMode) -> Result<Self> {
        let mut session = management
            .session_config
            .clone()
            .context("session configuration missing")?;
        session.video = video_mode(session.video, mode);
        let shown = management.video.clone().context("screen video missing")?;
        let target = StreamTarget::with_live_output(management.stream_target, &session.video);
        Ok(Self {
            session: Some(session),
            target: Some(target),
            source_output_changed: true,
            video: Some(video_mode(shown, mode)),
        })
    }

    pub(super) fn commit(self, management: &mut ManagementState) -> Self {
        Self {
            session: std::mem::replace(&mut management.session_config, self.session),
            target: std::mem::replace(&mut management.stream_target, self.target),
            source_output_changed: std::mem::replace(
                &mut management.source_output_changed,
                self.source_output_changed,
            ),
            video: std::mem::replace(&mut management.video, self.video),
        }
    }
}

pub(super) async fn write_result(
    mut send: quinn::SendStream,
    result: Result<LiveResult, LiveFailure>,
    recovering: bool,
) -> Result<()> {
    let reply = match result {
        Ok(result) => Reply {
            ok: true,
            message: "ok".into(),
            settings: Some(json!(result)),
            ..Default::default()
        },
        Err(failure) => failure_reply(failure),
    };
    tokio::time::timeout(Duration::from_secs(2), write_json(&mut send, &reply)).await??;
    send.finish()?;
    if recovering {
        // The recovery tick can close the peer once the worker drops its slot.
        let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
    }
    Ok(())
}

fn failure_reply(failure: LiveFailure) -> Reply {
    let message = failure
        .refusal_reason()
        .unwrap_or_else(|| match failure.code.as_str() {
            codes::LIVE_TIMEOUT | codes::LIVE_REFUSED
                if failure.partial.is_some() && failure.layer != Some(Layer::Game) =>
            {
                "The game applied settings, but the stream did not change.".into()
            }
            codes::LIVE_TIMEOUT => "The game did not answer in time.".into(),
            codes::NOT_PLAYING => "No game is running in this session.".into(),
            codes::BUSY => "A settings change is already in progress.".into(),
            codes::OWNER_ONLY => "Only the host's owner can change this.".into(),
            codes::STORAGE => "The game applied settings, but they could not be saved.".into(),
            codes::VALUE_INVALID | "bad-body" => "Invalid settings request.".into(),
            _ => "This setting cannot change while playing.".into(),
        });
    let mut reply = live_events::refusal(&failure.code, &message);
    if let Some(layer) = failure.layer {
        reply.error.as_mut().unwrap()["layer"] = json!(layer);
    }
    reply.settings = failure.partial.map(|partial| json!(partial));
    reply
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{OutputMode, Screen, json, publish_ready};

    #[tokio::test]
    async fn live_restart_updates_target_and_never_commits_after_attach_failure() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let profile = directory.path().join("identity");
        let identity = ServerIdentity::load_or_create(&profile)?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let (client, peer) = tokio::join!(
            connect_as(server.local_addr()?, identity.certificate_der(), &identity),
            async { server.accept().await.unwrap().await },
        );
        let (_endpoint, client) = client?;
        let peer = peer?;
        let connection = peer.stable_id();
        let unit = "fixture-attachment";
        let credential = StreamGrant {
            device: identity.fingerprint(),
            token: String::new(),
        };
        let original = mss_media::VideoConfig {
            width: 1920,
            height: 1080,
            fps: 60,
            ..Default::default()
        };
        let mut supervisor = SessionState::new(Duration::from_secs(1));
        supervisor.start("fixture-game".into(), credential.device.clone())?;
        let mut fixture = Host {
            management: ManagementState {
                session_config: Some(HostConfig {
                    video: original.clone(),
                    ..Default::default()
                }),
                video: Some(original.clone()),
                fixture_session: Some(unit.into()),
                ..Default::default()
            },
            supervisor,
            owner_connection: Some(connection),
            ..Host::fixture(profile)
        };
        crate::group_sync::fixture::add(&mut fixture, &identity, "fixture");
        let host = Arc::new(Mutex::new(fixture));
        let serving = tokio::spawn(serve_connection(host.clone(), peer.clone()));
        let screen = Screen {
            peer,
            device: credential.device.clone(),
            instance: unit.into(),
            attachment: unit.into(),
        };
        let (mut send, mut events) = client.open_bi().await?;
        write_json(
            &mut send,
            &Request {
                version: 1,
                credential: credential.clone(),
                action: Action::SessionEvents {},
            },
        )
        .await?;
        send.finish()?;
        assert!(read_json::<Reply>(&mut events).await?.ok);
        let mode = OutputMode {
            width: 1280,
            height: 720,
            fps: 30,
        };
        // The format writer disappears after commit, before releasing capture.
        let previous = {
            let mut h = host.lock().await;
            super::ModeUpdate::new(&h.management, mode)?.commit(&mut h.management)
        };
        let (writer, written) = tokio::sync::oneshot::channel::<()>();
        drop(writer);
        assert!(
            previous
                .finish(&host, |h| screen.matches(h), async { Ok(written.await?) })
                .await
                .is_err()
        );
        {
            let h = host.lock().await;
            assert_eq!(h.management.video.as_ref().unwrap().width, original.width);
            assert_eq!(
                h.management.session_config.as_ref().unwrap().video.height,
                original.height
            );
            assert!(h.management.stream_target.is_none());
            assert!(!h.management.source_output_changed);
        }
        let format = StreamFormat {
            epoch: 4,
            width: mode.width,
            height: mode.height,
            fps: mode.fps,
            codec: None,
            hdr: None,
        };
        {
            let mut h = host.lock().await;
            assert!(
                publish_ready(
                    &mut h,
                    &screen,
                    Err(anyhow::anyhow!("capture fixture failed")),
                    mode
                )
                .is_err()
            );
            h.management.fixture_session = Some("replacement-attachment".into());
            let failure = publish_ready(&mut h, &screen, Ok(format), mode)
                .err()
                .unwrap();
            assert!(failure.is::<mygs_host::live_settings::SessionEnded>());
            assert_eq!(h.management.video.as_ref().unwrap().width, original.width);
            assert_eq!(
                h.management.session_config.as_ref().unwrap().video.width,
                original.width
            );
            assert!(h.management.stream_target.is_none());
            assert!(!h.management.source_output_changed);
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(25), events.read_chunk(1, true))
                .await
                .is_err()
        );

        let written = {
            let mut h = host.lock().await;
            h.management.fixture_session = Some(unit.into());
            let (written, _) = publish_ready(&mut h, &screen, Ok(format), mode)?;
            let video = h.management.video.as_ref().unwrap();
            let session = &h.management.session_config.as_ref().unwrap().video;
            assert_eq!(
                (video.width, video.height, video.fps),
                (mode.width, mode.height, mode.fps)
            );
            assert_eq!(
                (session.width, session.height, session.fps),
                (mode.width, mode.height, mode.fps)
            );
            assert!(h.management.source_output_changed);
            let target = h.management.stream_target.unwrap();
            let mut caps = ClientCapabilities {
                max_width: mode.width,
                max_height: mode.height,
                max_fps: mode.fps,
                target_resolution: true,
                ..Default::default()
            };
            target.check_capabilities(&caps)?;
            caps.max_fps -= 1;
            assert!(target.check_capabilities(&caps).is_err());
            written
        };
        written.await?;
        let published: StreamFormat = read_event_json(&mut events).await?;
        assert_eq!(json!(published), json!(format));
        let status: Reply = request(
            &client,
            &Request {
                version: 1,
                credential,
                action: Action::Status,
            },
        )
        .await?;
        assert!(status.ok);
        assert!(
            status
                .server_capabilities
                .unwrap()
                .iter()
                .any(|cap| cap == super::CAPABILITY)
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(25), events.read_chunk(1, true))
                .await
                .is_err()
        );
        client.close(0u32.into(), b"fixture complete");
        let _ = serving.await?;
        Ok(())
    }
}
