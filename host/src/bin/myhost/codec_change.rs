//! Rebuild the screen's encoder with another codec in the running session: a live codec
//! change the receiver asked for, or a fallback step after the encoder or the receiver's
//! decoder failed. Only receivers listing `mss_transport::LIVE_FORMAT_CAPABILITY` get it;
//! the others keep today's behaviour.
use super::{Host, live_apply, live_events};
use anyhow::{Context, Result, ensure};
use mss_media::{VideoCodec, VideoConfig};
use mss_transport::quinn;
use mygs_host::{
    Reply, codec_fallback,
    live_settings::{Layer, LiveFailure, LiveResult},
    runtime::{CodecSource, RunningGame},
};
use mygs_store_contract::codes;
use serde_json::{Map, Value};
use std::{sync::Arc, time::Instant};
use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

pub(super) const KEY: &str = "streaming.video_codec";

/// The value of a live change that asks for the codec alone.
pub(super) fn requested(values: &Map<String, Value>) -> Option<Value> {
    (values.len() == 1).then(|| values.get(KEY).cloned())?
}

/// The screen this change belongs to, still attached on the same connection.
#[derive(Clone)]
pub(super) struct Screen {
    pub(super) connection: usize,
    pub(super) instance: String,
    attachment: String,
}

impl Screen {
    pub(super) fn new(connection: usize, running: &RunningGame) -> Self {
        Self {
            connection,
            instance: running.instance_id.clone(),
            attachment: running.session_id.clone(),
        }
    }

    // The game outlives its screens. Even the same QUIC peer can resume it.
    fn owns(&self, instance: &str, attachment: &str, connection: Option<usize>) -> bool {
        self.instance == instance
            && self.attachment == attachment
            && connection == Some(self.connection)
    }

    pub(super) fn running<'a>(&self, h: &'a mut Host) -> Result<&'a mut RunningGame> {
        ensure!(!h.management.stopping, "the screen detached");
        h.running
            .as_mut()
            .filter(|r| {
                self.owns(&r.instance_id, &r.session_id, h.owner_connection)
                    && r.attachment_on(self.connection)
            })
            .context("the screen detached")
    }
}

/// The screen's media failed. True when a fallback step started; false keeps today's detach.
pub(super) fn fallback_on_failure(host: &Arc<Mutex<Host>>, h: &mut Host, reason: &str) -> bool {
    if !h
        .running
        .as_ref()
        .is_some_and(RunningGame::media_failed_alone)
    {
        return false;
    }
    let Some(connection) = h.owner_connection else {
        return false;
    };
    start_fallback(host, h, connection, &format!("encoder failed: {reason}"))
}

/// `session.decoder_failed` from the screen's receiver.
pub(super) fn decoder_failed(
    host: &Arc<Mutex<Host>>,
    h: &mut Host,
    connection: usize,
    device: &str,
) -> Reply {
    let attached = h
        .running
        .as_ref()
        .is_some_and(|r| r.attachment_on(connection));
    if !live_events::owns_session(h, connection, device) || !attached {
        return live_events::not_playing();
    }
    if start_fallback(host, h, connection, "the receiver's decoder failed") {
        Reply {
            ok: true,
            message: "ok".into(),
            ..Reply::default()
        }
    } else {
        live_events::refusal(codes::LIVE_REFUSED, "No other codec is left to try.")
    }
}

fn start_fallback(host: &Arc<Mutex<Host>>, h: &mut Host, connection: usize, why: &str) -> bool {
    let Some(running) = h.running.as_ref() else {
        return false;
    };
    let Some(source) = running.codec_source() else {
        return false;
    };
    let from = format!("{:?} {:?}", source.video.codec, source.video.encoder);
    let now = Instant::now();
    if !codec_fallback::due(h.management.codec_fallback_at, now) {
        mygs_library::log::line(
            "video",
            &format!(
                "codec fallback from {from} refused: the last step was under 10 s ago ({why})"
            ),
        );
        return false;
    }
    if codec_fallback::ladder(&source.video, &source.codecs).is_empty() {
        mygs_library::log::line(
            "video",
            &format!("codec fallback: nothing below {from} ({why})"),
        );
        return false;
    }
    if h.management.events_for(connection).is_none() {
        return false;
    }
    let Ok(slot) = h.management.live_apply_slot.clone().try_lock_owned() else {
        return false;
    };
    h.management.codec_fallback_at = Some(now);
    let screen = Screen::new(connection, running);
    mygs_library::log::line("video", &format!("codec fallback from {from}: {why}"));
    let host = host.clone();
    tokio::spawn(async move {
        let _slot: OwnedMutexGuard<()> = slot;
        let gpu_only = source.gpu_only;
        let next = tokio::task::spawn_blocking(move || {
            codec_fallback::step(&source.video, &source.codecs, |video| {
                mss_capture::probe_video_mode(video, gpu_only)
            })
        })
        .await
        .ok()
        .flatten();
        let result = match next {
            Some(video) => {
                mygs_library::log::line(
                    "video",
                    &format!("codec fallback to {:?} {:?}", video.codec, video.encoder),
                );
                rebuild(&host, &screen, video, None).await
            }
            None => Err(anyhow::anyhow!(
                "no codec below {from} passed the encoder probe"
            )),
        };
        if let Err(error) = result {
            fail(&host, &screen, format!("codec fallback failed: {error:#}")).await;
        }
    });
    true
}

/// Mark the screen's stream failed so the tick detaches it as before.
pub(super) async fn fail(host: &Arc<Mutex<Host>>, screen: &Screen, reason: String) {
    mygs_library::log::line("video", &reason);
    let mut h = host.lock().await;
    if let Ok(running) = screen.running(&mut h) {
        running.fail_codec_change(reason);
    }
}

/// Replace the media worker with `video`, publish its format to the screen, then deliver.
/// The caller holds the live change slot.
pub(super) async fn rebuild(
    host: &Arc<Mutex<Host>>,
    screen: &Screen,
    video: VideoConfig,
    gpu_fallback: Option<mss_capture::GpuFailureReason>,
) -> Result<()> {
    let mut pending = {
        let mut h = host.lock().await;
        let running = screen.running(&mut h)?;
        running.reuse_unpublished_epoch();
        match gpu_fallback {
            Some(reason) => running.begin_gpu_memory_rebuild(&video, reason)?,
            None => running.begin_live_media(&video)?,
        }
    };
    let format = pending.ready().await;
    let written = {
        let mut h = host.lock().await;
        let format = format?;
        screen.running(&mut h)?;
        let written = h
            .management
            .events_for(screen.connection)
            .context("session event stream ended")?
            .publish(format)?;
        screen.running(&mut h)?.accept_live_media(format);
        // Later live mode changes start from the new codec. A new attachment negotiates again.
        if let Some(shown) = h.management.video.as_mut() {
            shown.codec = video.codec;
            shown.container = video.container;
            shown.encoder = video.encoder.clone();
        }
        written
    };
    pending.release_after_format(written).await
}

/// A live `streaming.video_codec` change from the screen.
pub(super) async fn dispatch(
    host: &Arc<Mutex<Host>>,
    h: MutexGuard<'_, Host>,
    peer: &quinn::Connection,
    device: &str,
    value: Value,
    send: quinn::SendStream,
) -> Result<()> {
    let admitted = admit(&h, peer.stable_id(), device, &value);
    let (screen, video, slot) = match admitted {
        Ok(None) => {
            drop(h);
            return live_apply::write_result(send, Ok(done(value)), false).await;
        }
        Ok(Some(change)) => change,
        Err(failure) => {
            drop(h);
            return live_apply::write_result(send, Err(failure), false).await;
        }
    };
    drop(h);
    let host = host.clone();
    tokio::spawn(async move {
        let _slot = slot;
        let result = change(&host, &screen, video).await.map(|()| done(value));
        let _ = live_apply::write_result(send, result, false).await;
    });
    Ok(())
}

type Admitted = Option<(Screen, (VideoConfig, bool), OwnedMutexGuard<()>)>;

/// `None`: nothing to change. The video carries the probe's GPU-only flag.
fn admit(
    h: &Host,
    connection: usize,
    device: &str,
    value: &Value,
) -> Result<Admitted, LiveFailure> {
    let not_playing = || LiveFailure::new(codes::NOT_PLAYING, None);
    let subscribed = h.management.events_for(connection).is_some();
    if !live_events::owns_session(h, connection, device) || !subscribed {
        return Err(not_playing());
    }
    let running = h
        .running
        .as_ref()
        .filter(|r| r.attachment_on(connection))
        .ok_or_else(not_playing)?;
    let source = running
        .codec_source()
        .ok_or_else(|| LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Device)))?;
    let Some(video) = target(&source, value)? else {
        return Ok(None);
    };
    let slot = h
        .management
        .live_apply_slot
        .clone()
        .try_lock_owned()
        .map_err(|_| LiveFailure::new(codes::BUSY, None))?;
    let screen = Screen::new(connection, running);
    Ok(Some((screen, (video, source.gpu_only), slot)))
}

/// The video a live codec value asks for; `None` when it changes nothing.
fn target(source: &CodecSource, value: &Value) -> Result<Option<VideoConfig>, LiveFailure> {
    if value == "auto" {
        return Ok(None);
    }
    let codec: VideoCodec = serde_json::from_value(value.clone())
        .map_err(|_| LiveFailure::new(codes::VALUE_INVALID, None))?;
    if codec == source.video.codec {
        return Ok(None);
    }
    let ten_bit = source.video.hdr || source.video.ten_bit;
    if !source.codecs.contains(&codec) || (ten_bit && codec == VideoCodec::H264) {
        return Err(LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Device)));
    }
    let encoder = source.video.encoder.clone();
    Ok(Some(codec_fallback::with_codec(
        &source.video,
        codec,
        encoder,
    )))
}

async fn change(
    host: &Arc<Mutex<Host>>,
    screen: &Screen,
    (mut video, gpu_only): (VideoConfig, bool),
) -> Result<(), LiveFailure> {
    let probe = video.clone();
    let probed =
        tokio::task::spawn_blocking(move || mss_capture::probe_video_mode(&probe, gpu_only))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|probed| probed);
    video.encoder = probed.map_err(|error| {
        mygs_library::log::line(
            "video",
            &format!("live codec change probe failed: {error:#}"),
        );
        LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Encoder))
    })?;
    let before = {
        let mut h = host.lock().await;
        let running = screen.running(&mut h).ok();
        running.and_then(|running| running.codec_source())
    };
    if let Err(error) = rebuild(host, screen, video, None).await {
        mygs_library::log::line("video", &format!("live codec change failed: {error:#}"));
        // The stream worked before the change, so it goes back to that.
        let restored = match before {
            Some(before) => rebuild(host, screen, before.video, None).await,
            None => Err(error),
        };
        if let Err(error) = restored {
            // Record the failure before releasing the live change slot.
            fail(
                host,
                screen,
                format!("the codec before the change failed: {error:#}"),
            )
            .await;
        }
        return Err(LiveFailure::new(codes::LIVE_REFUSED, Some(Layer::Capture)));
    }
    Ok(())
}

fn done(value: Value) -> LiveResult {
    LiveResult {
        applied: Default::default(),
        values: Map::from_iter([(KEY.to_owned(), value)]),
        refused: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_media::{Encoder, VideoContainer};
    use serde_json::json;

    #[test]
    fn stale_media_work_cannot_fail_a_resumed_screen() {
        let screen = Screen {
            instance: "game".into(),
            attachment: "first".into(),
            connection: 1,
        };
        assert!(screen.owns("game", "first", Some(1)));
        assert!(!screen.owns("game", "second", Some(1)));
        assert!(!screen.owns("game", "first", Some(2)));
        assert!(!screen.owns("game", "first", None));
        assert!(!screen.owns("other", "first", Some(1)));
    }

    #[test]
    fn only_a_codec_alone_takes_the_codec_path() {
        let one = |key: &str| Map::from_iter([(key.to_owned(), json!("hevc"))]);
        assert_eq!(requested(&one(KEY)), Some(json!("hevc")));
        assert_eq!(requested(&one("display.fps")), None);
        let mut both = one(KEY);
        both.insert("display.fps".into(), json!(30));
        assert_eq!(requested(&both), None);
        assert_eq!(done(json!("av1")).values[KEY], "av1");
    }

    #[test]
    fn live_codec_transitions() {
        let source = |codec: VideoCodec, hdr: bool| CodecSource {
            video: VideoConfig {
                codec,
                container: VideoContainer::AnnexB,
                encoder: Encoder::Nvenc,
                hdr,
                ..Default::default()
            },
            codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
            gpu_only: false,
        };
        let code = |result: Result<Option<VideoConfig>, LiveFailure>| result.unwrap_err().code;
        // H.264 to HEVC rebuilds on the same encoder and container family.
        let next = target(&source(VideoCodec::H264, false), &json!("hevc"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (next.codec, next.encoder, next.container),
            (VideoCodec::Hevc, Encoder::Nvenc, VideoContainer::AnnexB)
        );
        // The same codec and Auto change nothing.
        assert!(
            target(&source(VideoCodec::Hevc, false), &json!("hevc"))
                .unwrap()
                .is_none()
        );
        assert!(
            target(&source(VideoCodec::Hevc, false), &json!("auto"))
                .unwrap()
                .is_none()
        );
        // A codec the receiver does not play, and HDR to H.264, are refused.
        assert_eq!(
            code(target(&source(VideoCodec::H264, false), &json!("av1"))),
            codes::LIVE_REFUSED
        );
        assert_eq!(
            code(target(&source(VideoCodec::Hevc, true), &json!("h264"))),
            codes::LIVE_REFUSED
        );
        assert_eq!(
            code(target(&source(VideoCodec::H264, false), &json!("vp9"))),
            codes::VALUE_INVALID
        );
    }
}
