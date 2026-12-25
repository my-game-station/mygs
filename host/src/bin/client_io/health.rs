use mss_transport::quinn;
use mygs_host::{Action, Reply, Request, StreamGrant};
use std::time::Duration;
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};

/// How the link reads; the overlay shows one line for Fair and Poor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Good,
    Fair,
    Poor,
}
/// (level, loss % at or above, latency ms at or above), worst first. The same numbers as
/// Android's `apps/android/core/.../stream/ConnectionQuality.kt`.
pub const THRESHOLDS: [(Quality, f64, f64); 2] =
    [(Quality::Poor, 2.0, 80.0), (Quality::Fair, 0.3, 40.0)];
/// Nothing measured reads as Good.
pub fn quality(loss_percent: Option<f64>, latency_ms: Option<f64>) -> Quality {
    let (loss, latency) = (loss_percent.unwrap_or(0.0), latency_ms.unwrap_or(0.0));
    THRESHOLDS
        .into_iter()
        .find(|&(_, l, t)| loss >= l || latency >= t)
        .map_or(Quality::Good, |(q, _, _)| q)
}
impl Quality {
    pub fn notice(self) -> Option<&'static str> {
        match self {
            Self::Good => None,
            Self::Fair => Some("Weak connection"),
            Self::Poor => Some("Poor connection"),
        }
    }
}
/// What the overlay shows, fed once per sample: a worse level shows at once, and a better
/// one only after 3 better samples in a row and at least 3 s, as the Android chip does.
pub struct QualityHold {
    shown: Quality,
    since: std::time::Instant,
    better: u32,
}
impl QualityHold {
    pub fn new(now: std::time::Instant) -> Self {
        Self {
            shown: Quality::Good,
            since: now,
            better: 0,
        }
    }
    pub fn feed(&mut self, level: Quality, now: std::time::Instant) -> Quality {
        if level > self.shown {
            (self.shown, self.since, self.better) = (level, now, 0);
        } else if level < self.shown {
            self.better += 1;
            if self.better >= 3
                && now.saturating_duration_since(self.since) >= Duration::from_secs(3)
            {
                (self.shown, self.since, self.better) = (level, now, 0);
            }
        } else {
            self.better = 0;
        }
        self.shown
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEnd {
    /// The game ended; how, when the host said so for this session.
    Clean(Option<mss_transport::CloseReason>),
    Quality(mss_transport::QualityRefusal),
    Failed(Failed),
    /// Another device took the game: a hand-over, as Android shows it, not an end.
    Moved,
}
/// A session the host's status ended as a failure: the old message, and the reason the app
/// words it from (`MyGS end reason:`), so it never shows the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed(pub String, pub mss_transport::CloseReason);
impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Failed {}
fn failed(message: String, reason: mss_transport::CloseReason) -> Option<SessionEnd> {
    Some(SessionEnd::Failed(Failed(message, reason)))
}

/// The end of a connection a request failed on: the host's typed close, a lost link, else
/// connection-ended (no typed reason).
fn connection_end(close: Option<&quinn::ConnectionError>) -> mss_transport::CloseReason {
    match close {
        Some(quinn::ConnectionError::ApplicationClosed(c)) => {
            mss_transport::CloseReason::from_close(c.error_code.into_inner(), &c.reason)
        }
        Some(other) => super::exit::lost(other),
        None => None,
    }
    .unwrap_or(mss_transport::CloseReason::ConnectionEnded)
}

/// Control health runs independently from input/media. Its watch queue contains at
/// most one bounded terminal error and belongs to one attachment generation.
pub struct SessionHealth {
    pub receiver: watch::Receiver<Option<SessionEnd>>,
    pub state_receiver: watch::Receiver<mygs_host::MediaState>,
    /// This screen's role as the host last named it (`Reply::role`): a joined screen reads
    /// Lead once it was promoted.
    pub role_receiver: watch::Receiver<Option<mygs_host::ScreenRole>>,
    pub notice_receiver: watch::Receiver<Option<String>>,
    /// Whether the game in an HDR stream draws HDR, once the host said it.
    pub source_hdr_receiver: watch::Receiver<Option<bool>>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}
impl SessionHealth {
    pub fn start(connection: quinn::Connection, credential: StreamGrant, session: String) -> Self {
        let (stop, mut stopped) = oneshot::channel();
        let (sender, receiver) = watch::channel(None);
        let (notice_sender, notice_receiver) = watch::channel(None);
        let (state_sender, state_receiver) = watch::channel(mygs_host::MediaState::Starting);
        let (role_sender, role_receiver) = watch::channel(None);
        let (source_hdr_sender, source_hdr_receiver) = watch::channel(None);
        let task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            let mut source_hdr = None;
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {_=&mut stopped=>return,_=interval.tick()=>{}}
                // Finish an in-flight request before graceful stop so cancellation
                // does not reset a control stream while the host is replying.
                let request = Request {
                    version: 1,
                    credential: credential.clone(),
                    action: Action::Status,
                };
                let reply = tokio::time::timeout(
                    Duration::from_secs(3),
                    mss_transport::request::<_, Reply>(&connection, &request),
                )
                .await;
                let end = match reply {
                    Ok(Ok(reply)) => {
                        let notice = reply
                            .service_notice
                            .as_deref()
                            .filter(|text| mygs_store_steam::session_monitor::valid_notice(text))
                            .map(|text| {
                                text.chars()
                                    .filter(|ch| !ch.is_control())
                                    .take(512)
                                    .collect::<String>()
                            });
                        if *notice_sender.borrow() != notice {
                            let _ = notice_sender.send(notice);
                        }
                        // The app words this; `hdr` means the game shows HDR in the HDR stream.
                        if reply.source_hdr.is_some() && reply.source_hdr != source_hdr {
                            source_hdr = reply.source_hdr;
                            eprintln!(
                                "MyGS picture: {}",
                                if source_hdr == Some(true) {
                                    "hdr"
                                } else {
                                    "hdr-game-sdr"
                                }
                            );
                            let _ = source_hdr_sender.send(source_hdr);
                        }
                        if reply.role.is_some() && *role_sender.borrow() != reply.role {
                            let _ = role_sender.send(reply.role);
                        }
                        if let Some(state) = reply.media_state
                            && *state_sender.borrow() != state
                        {
                            let _ = state_sender.send(state);
                        }
                        status_end(&reply, &session)
                    }
                    // A transport error takes the connection's own end: the host's close or
                    // a lost link, else no typed reason.
                    Ok(Err(error)) => failed(
                        format!("host session health check failed: {error}"),
                        connection_end(connection.close_reason().as_ref()),
                    ),
                    Err(_) => failed(
                        "host session health check timed out".into(),
                        mss_transport::CloseReason::ConnectionEnded,
                    ),
                };
                if let Some(end) = end {
                    let end = match end {
                        SessionEnd::Quality(reason) => SessionEnd::Quality(reason),
                        SessionEnd::Clean(reason) => SessionEnd::Clean(reason),
                        SessionEnd::Moved => SessionEnd::Moved,
                        SessionEnd::Failed(Failed(error, reason)) => {
                            SessionEnd::Failed(Failed(error.chars().take(512).collect(), reason))
                        }
                    };
                    let _ = sender.send(Some(end));
                    return;
                }
            }
        });
        Self {
            receiver,
            state_receiver,
            role_receiver,
            notice_receiver,
            source_hdr_receiver,
            stop: Some(stop),
            task,
        }
    }
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if tokio::time::timeout(Duration::from_secs(4), &mut self.task)
            .await
            .is_err()
        {
            self.task.abort();
            let _ = (&mut self.task).await;
        }
    }
}
impl Drop for SessionHealth {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn status_end(reply: &Reply, session: &str) -> Option<SessionEnd> {
    if let Some(reason) = reply
        .error
        .as_ref()
        .and_then(mss_transport::QualityRefusal::from_wire)
    {
        return Some(SessionEnd::Quality(reason));
    }
    // How it ended, only when the host says so for this session.
    let said = reply
        .session_end
        .as_ref()
        .filter(|end| end.session_id == session)
        .map(|end| end.reason);
    let failure = said.unwrap_or(mss_transport::CloseReason::ConnectionEnded);
    if let Some(error) = &reply.session_error {
        return failed(format!("host ended the game session: {error}"), failure);
    }
    // The game's end stops its capture, so media reads failed until the host closes the
    // session: a game-over end the host already said is a clean end.
    if said.is_some_and(mss_transport::CloseReason::game_over) {
        return Some(SessionEnd::Clean(said));
    }
    if reply.media_state == Some(mygs_host::MediaState::Failed) {
        return failed("host media setup or stream failed".into(), failure);
    }
    if !reply.ok {
        return failed(
            format!("host rejected session status: {}", reply.message),
            failure,
        );
    }
    if reply.running.is_none() && reply.session_id.is_none() {
        return Some(SessionEnd::Clean(said));
    }
    if reply.session_id.as_deref() != Some(session) {
        return Some(SessionEnd::Moved);
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thresholds_match_the_android_table() {
        let kt = include_str!(
            "../../../../apps/android/core/src/main/java/app/mygs/core/stream/ConnectionQuality.kt"
        );
        for (_, loss, latency) in THRESHOLDS {
            assert!(kt.contains(&format!("{loss:.1}")), "{loss}");
            assert!(kt.contains(&format!("{latency:.1}")), "{latency}");
        }
        assert_eq!(quality(Some(2.0), None), Quality::Poor);
        assert_eq!(quality(Some(1.99), None), Quality::Fair);
        assert_eq!(quality(None, Some(80.0)), Quality::Poor);
        assert_eq!(quality(None, Some(40.0)), Quality::Fair);
        assert_eq!(quality(Some(0.29), Some(39.9)), Quality::Good);
        assert_eq!(quality(None, None), Quality::Good);
        assert_eq!(Quality::Good.notice(), None);
        assert_eq!(Quality::Poor.notice(), Some("Poor connection"));
    }
    #[test]
    fn the_notice_shows_at_once_and_clears_after_three_better_seconds() {
        let t = std::time::Instant::now();
        let s = |n: u64| t + Duration::from_secs(n);
        let mut hold = QualityHold::new(t);
        assert_eq!(hold.feed(Quality::Poor, s(0)), Quality::Poor);
        assert_eq!(hold.feed(Quality::Good, s(1)), Quality::Poor);
        assert_eq!(hold.feed(Quality::Good, s(2)), Quality::Poor);
        assert_eq!(hold.feed(Quality::Good, s(3)), Quality::Good);
        assert_eq!(hold.feed(Quality::Fair, s(4)), Quality::Fair);
        assert_eq!(hold.feed(Quality::Good, s(5)), Quality::Fair);
        assert_eq!(hold.feed(Quality::Fair, s(6)), Quality::Fair);
        assert_eq!(hold.feed(Quality::Good, s(7)), Quality::Fair);
    }
    #[test]
    fn status_quality_error_survives_game_teardown_without_exposing_host_details() {
        let reason = mss_transport::QualityRefusal::HdrSourceUnavailable;
        let reply: Reply = serde_json::from_value(serde_json::json!({
            "ok":true,"games":[],"running":null,"session_id":null,"message":"ok",
            "session_error":"private driver text","error":reason.wire(),
        }))
        .unwrap();
        assert_eq!(
            status_end(&reply, "old-session"),
            Some(SessionEnd::Quality(reason))
        );
    }
    #[test]
    fn an_end_id_from_a_later_host_still_reads_the_status_as_a_clean_end() {
        let reply: Reply = serde_json::from_value(serde_json::json!({
            "ok":true,"message":"ok","games":[],"running":null,"session_id":null,
            "session_end":{"session_id":"old-session","reason":"later-reason"},
        }))
        .unwrap();
        assert_eq!(reply.session_end, None);
        assert_eq!(
            status_end(&reply, "old-session"),
            Some(SessionEnd::Clean(None))
        );
    }
    #[test]
    fn clean_host_end_does_not_hide_media_or_session_errors() {
        let mut reply: Reply = serde_json::from_value(serde_json::json!({"ok":true,"message":"ok","games":[],"running":null,"session_id":null})).unwrap();
        assert_eq!(
            status_end(&reply, "old-session"),
            Some(SessionEnd::Clean(None))
        );
        // How it ended counts only for this device's own session.
        reply.session_end = Some(mygs_host::SessionEnd {
            session_id: "old-session".into(),
            reason: mss_transport::CloseReason::GameCrashed,
            message: None,
        });
        assert_eq!(
            status_end(&reply, "old-session"),
            Some(SessionEnd::Clean(Some(
                mss_transport::CloseReason::GameCrashed
            )))
        );
        assert_eq!(status_end(&reply, "other"), Some(SessionEnd::Clean(None)));
        // A failure keeps its message and takes the host's word for this session, else
        // connection-ended (no typed reason): the app words it as before.
        reply.session_error = Some("cleanup failed".into());
        assert!(
            matches!(status_end(&reply, "old-session"), Some(SessionEnd::Failed(Failed(error, mss_transport::CloseReason::GameCrashed))) if error.contains("cleanup failed"))
        );
        reply.session_end = None;
        assert!(
            matches!(status_end(&reply, "old-session"), Some(SessionEnd::Failed(Failed(error, mss_transport::CloseReason::ConnectionEnded))) if error.contains("cleanup failed"))
        );
        reply.session_error = None;
        reply.media_state = Some(mygs_host::MediaState::Failed);
        assert_eq!(
            status_end(&reply, "old-session"),
            Some(SessionEnd::Failed(Failed(
                "host media setup or stream failed".into(),
                mss_transport::CloseReason::ConnectionEnded
            )))
        );
        reply.media_state = None;
        reply.ok = false;
        assert!(matches!(
            status_end(&reply, "old-session"),
            Some(SessionEnd::Failed(Failed(
                _,
                mss_transport::CloseReason::ConnectionEnded
            )))
        ));
    }
    /// The status read between the host saying the game ended and its close sees failed
    /// media and a running session: that is still the game's clean end.
    #[test]
    fn a_game_end_said_before_the_close_is_clean_despite_failed_media() {
        let mut reply: Reply = serde_json::from_value(serde_json::json!({
            "ok":true,"message":"ok","games":[],"running":"g","session_id":"mine",
            "media_state":"failed",
            "session_end":{"session_id":"mine","reason":"game-ended"},
        }))
        .unwrap();
        assert_eq!(
            status_end(&reply, "mine"),
            Some(SessionEnd::Clean(Some(
                mss_transport::CloseReason::GameEnded
            )))
        );
        // Without the host's word it stays a failure, worded as before.
        reply.session_end = None;
        assert!(matches!(
            status_end(&reply, "mine"),
            Some(SessionEnd::Failed(Failed(
                _,
                mss_transport::CloseReason::ConnectionEnded
            )))
        ));
    }
    /// A Status request cut by the connection's end takes that end, not a failed stream.
    #[test]
    fn a_failed_request_takes_the_connections_end() {
        use mss_transport::CloseReason;
        let closed = |code: u32, text: &[u8]| {
            quinn::ConnectionError::ApplicationClosed(quinn::ApplicationClose {
                error_code: code.into(),
                reason: text.to_vec().into(),
            })
        };
        assert_eq!(
            connection_end(Some(&quinn::ConnectionError::Reset)),
            CloseReason::NetworkLost
        );
        assert_eq!(
            connection_end(Some(&quinn::ConnectionError::TimedOut)),
            CloseReason::NetworkLost
        );
        assert_eq!(
            connection_end(Some(&closed(7, b"game ended"))),
            CloseReason::GameCrashed
        );
        for untyped in [
            Some(closed(0, b"viewing ended")),
            Some(quinn::ConnectionError::LocallyClosed),
            None,
        ] {
            assert_eq!(
                connection_end(untyped.as_ref()),
                CloseReason::ConnectionEnded
            );
        }
    }
    /// Another device holding the game is a hand-over: never a failure with a game-end reason.
    #[test]
    fn a_moved_session_is_a_hand_over() {
        let reply: Reply = serde_json::from_value(serde_json::json!({"ok":true,"message":"ok","games":[],"running":"g","session_id":"other"})).unwrap();
        assert_eq!(status_end(&reply, "mine"), Some(SessionEnd::Moved));
        assert_eq!(status_end(&reply, "other"), None);
    }
    #[test]
    fn nonblocking_service_notice_never_ends_the_selected_session() {
        let reply: Reply = serde_json::from_value(serde_json::json!({"ok":true,"message":"ok","games":[],"running":"game","session_id":"same-session","service_notice":mygs_store_steam::session_monitor::NOTICES[0]})).unwrap();
        assert_eq!(status_end(&reply, "same-session"), None);
    }
    #[tokio::test]
    async fn host_terminal_error_is_detected_without_media_or_gpu() {
        use mss_transport::{read_json, write_json};
        let link = super::super::link().await.unwrap();
        let (peer, connection) = (link.host.clone(), link.device.clone());
        let serving = tokio::spawn(async move {
            let (mut send, mut receive) = peer.accept_bi().await.unwrap();
            let request: Request = read_json(&mut receive).await.unwrap();
            assert!(matches!(request.action, Action::Status));
            write_json(
                &mut send,
                &Reply {
                    server_capabilities: None,
                    error: None,
                    settings: None,
                    ok: true,
                    message: "ok".into(),
                    games: vec![],
                    running: None,
                    session_id: None,
                    video: None,
                    media_udp: None,
                    wake_interfaces: None,
                    quiet_while_streaming: None,
                    session_error: Some("encoder stopped".into()),
                    session_end: None,
                    service_notice: None,
                    input_capabilities: None,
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
            .await
            .unwrap();
            send.finish().unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let mut health = SessionHealth::start(
            connection.clone(),
            StreamGrant {
                device: "test".into(),
                token: "0".repeat(64),
            },
            "attachment".into(),
        );
        tokio::time::timeout(Duration::from_secs(2), health.receiver.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(health.receiver.borrow().as_ref(), Some(SessionEnd::Failed(Failed(error, _))) if error.contains("encoder stopped"))
        );
        health.stop().await;
        serving.await.unwrap();
        connection.close(0u32.into(), b"test complete");
        link.client.close(0u32.into(), b"test complete");
        link.server.close(0u32.into(), b"test complete");
        link.client.wait_idle().await;
        link.server.wait_idle().await;
    }
}
