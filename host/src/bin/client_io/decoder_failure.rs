//! The receiver's side of `live-format-v1`: it lists the capability when its player can
//! rebuild the decoder in place, and reports a decoder that cannot continue so the host
//! steps to another codec. Mirrors the Android receiver's messages.
use anyhow::{Context, Result};
use mss_media::VideoCodec;
use mss_transport::{LIVE_FORMAT_CAPABILITY, quinn};
use mygs_host::{Action, Reply, Request, StreamGrant};
use std::time::Duration;

/// Only the live player rebuilds in place, and the new format arrives as a session event.
pub fn listed(server: &[String], recording: bool) -> bool {
    let has = |name: &str| server.iter().any(|capability| capability == name);
    has(LIVE_FORMAT_CAPABILITY) && has("session-live-v1") && !recording
}

pub fn request(credential: &StreamGrant) -> Request {
    Request {
        version: 1,
        credential: credential.clone(),
        action: Action::SessionDecoderFailed {},
    }
}

/// True when the host started a codec step; a `stream.format` naming the codec follows.
pub async fn report(connection: quinn::Connection, credential: StreamGrant) -> Result<bool> {
    let reply: Reply = tokio::time::timeout(
        Duration::from_secs(5),
        mss_transport::request(&connection, &request(&credential)),
    )
    .await
    .context("the host did not answer the decoder failure")??;
    Ok(reply.ok)
}

/// Easier to decode than `codec`, best first. HDR has no H.264.
fn lighter(codec: VideoCodec, hdr: bool) -> &'static [VideoCodec] {
    match (codec, hdr) {
        (VideoCodec::Av1, false) => &[VideoCodec::Hevc, VideoCodec::H264],
        (VideoCodec::Av1, true) => &[VideoCodec::Hevc],
        (VideoCodec::Hevc, false) => &[VideoCodec::H264],
        _ => &[],
    }
}

/// The live change of the stream's codec, as the app's stream settings send it.
async fn codec_change(
    connection: &quinn::Connection,
    credential: &StreamGrant,
    codec: VideoCodec,
) -> Result<Reply> {
    let request = codec_request(credential, codec)?;
    tokio::time::timeout(
        Duration::from_secs(10),
        mss_transport::request(connection, &request),
    )
    .await
    .context("the host did not answer the codec change")?
}
fn codec_request(credential: &StreamGrant, codec: VideoCodec) -> Result<Request> {
    let value = serde_json::to_value(codec)?;
    Ok(Request {
        version: 1,
        credential: credential.clone(),
        action: Action::SessionSettingsApply {
            values: serde_json::Map::from_iter([("streaming.video_codec".into(), value)]),
        },
    })
}

/// The decoder works but does not keep up with `codec`: ask for a lighter one as a live change,
/// which the host refuses without touching the stream when it cannot encode it. Not a
/// decoder failure: that ends the stream when no other codec works.
pub async fn ask_lighter(
    connection: quinn::Connection,
    credential: StreamGrant,
    codec: VideoCodec,
    hdr: bool,
) {
    for &next in lighter(codec, hdr) {
        eprintln!("MyGS video: {codec:?} is too slow to decode here, asking for {next:?}");
        match codec_change(&connection, &credential, next).await {
            Ok(reply) if reply.ok => return,
            Ok(reply) => eprintln!("MyGS video: {next:?} refused: {}", reply.message),
            // No answer can still mean a change under way.
            Err(error) => {
                eprintln!("MyGS video: {next:?} not confirmed: {error:#}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_slow_decoder_only_asks_for_lighter_codecs() {
        use VideoCodec::{Av1, H264, Hevc};
        assert_eq!(lighter(Av1, false), [Hevc, H264]);
        assert_eq!(lighter(Av1, true), [Hevc]);
        assert_eq!(lighter(Hevc, false), [H264]);
        assert!(lighter(Hevc, true).is_empty());
        assert!(lighter(H264, false).is_empty());
        let credential = StreamGrant {
            device: "fixture".into(),
            token: "token".into(),
        };
        let request = codec_request(&credential, Hevc).unwrap();
        assert_eq!(
            serde_json::to_value(&request.action).unwrap(),
            serde_json::json!({
                "type": "session.settings.apply",
                "values": {"streaming.video_codec": "hevc"},
            })
        );
    }
    #[test]
    fn the_capability_needs_a_host_with_events_and_the_live_player() {
        let server = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let both = server(&[LIVE_FORMAT_CAPABILITY, "session-live-v1"]);
        assert!(listed(&both, false));
        assert!(!listed(&both, true));
        assert!(!listed(&server(&[LIVE_FORMAT_CAPABILITY]), false));
        assert!(!listed(&server(&["session-live-v1"]), false));
    }
    #[test]
    fn the_report_is_the_action_the_host_and_android_use() {
        let credential = StreamGrant {
            device: "fixture".into(),
            token: "0".repeat(64),
        };
        let sent = serde_json::to_value(request(&credential)).unwrap();
        assert_eq!(
            sent["action"],
            serde_json::json!({"type":"session.decoder_failed"})
        );
        let back: Request = serde_json::from_value(sent).unwrap();
        assert!(matches!(back.action, Action::SessionDecoderFailed {}));
    }
    #[test]
    fn a_format_event_may_name_the_codec_and_an_older_one_does_not() {
        let event = serde_json::json!({"type":"stream.format","epoch":4,"width":1280,
            "height":720,"fps":60,"codec":"hevc","hdr":false});
        let format: mygs_host::StreamFormat = serde_json::from_value(event).unwrap();
        assert_eq!(format.codec, Some(mss_media::VideoCodec::Hevc));
        assert_eq!(format.hdr, Some(false));
        let event = serde_json::json!({"type":"stream.format","epoch":4,"width":1280,"height":720,"fps":60});
        let format: mygs_host::StreamFormat = serde_json::from_value(event).unwrap();
        assert_eq!((format.codec, format.hdr), (None, None));
    }
}
