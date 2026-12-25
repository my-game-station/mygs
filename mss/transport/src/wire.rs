use anyhow::{Context, Result, bail};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::time::Duration;

pub const MAX_CONTROL: usize = 64 * 1024;
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// The existing first-picture allowance, shared by compositor readiness and media startup.
pub const GAME_READY_TIMEOUT: Duration = Duration::from_secs(120);
pub const GAME_READY_PROGRESS_CAPABILITY: &str = "game-ready-progress-v1";
pub const GAME_READY_PROGRESS_VERSION: u8 = 3;
/// A preparing frame may carry `progress` (0 to 1) while a store update runs. Asked for
/// with the launch's `update_progress`; older receivers get stage frames only.
pub const LAUNCH_UPDATE_PROGRESS_CAPABILITY: &str = "launch-update-progress-v1";
/// Frames a receiver that asked for update progress allows on top of its usual launch frames:
/// the holds of a store update (at most 15 minutes, a frame every 12 s or less often) and the
/// heartbeats while MyGS plans the update.
pub const LAUNCH_UPDATE_FRAMES: usize = 100;

pub fn encode_control<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    encode_bounded(value, MAX_CONTROL)
}

pub fn encode_bounded<T: Serialize>(value: &T, limit: usize) -> Result<Vec<u8>> {
    // Bounded writer rejects while serializing, not after allocating an oversized value.
    struct Limited(Vec<u8>, usize);
    impl std::io::Write for Limited {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if data.len() > self.1.saturating_sub(self.0.len()) {
                return Err(std::io::Error::other(
                    "control message exceeds its size limit",
                ));
            }
            self.0.extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = Limited(Vec::new(), limit);
    serde_json::to_writer(&mut out, value)?;
    Ok(out.0)
}
pub async fn write_json<T: Serialize>(stream: &mut quinn::SendStream, value: &T) -> Result<()> {
    tokio::time::timeout(CONTROL_TIMEOUT, write_event_json(stream, value))
        .await
        .context("control write timed out")?
}
/// Write a frame with the control framing. The event writer owns its write deadline.
pub async fn write_event_json<T: Serialize>(
    stream: &mut quinn::SendStream,
    value: &T,
) -> Result<()> {
    write_bounded(stream, value, MAX_CONTROL).await
}

pub async fn write_bounded<T: Serialize>(
    stream: &mut quinn::SendStream,
    value: &T,
    limit: usize,
) -> Result<()> {
    let bytes = encode_bounded(value, limit)?;
    stream
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .await?;
    stream.write_all(&bytes).await?;
    Ok(())
}
pub async fn read_json<T: DeserializeOwned>(stream: &mut quinn::RecvStream) -> Result<T> {
    tokio::time::timeout(CONTROL_TIMEOUT, read_event_json(stream))
        .await
        .context("control read timed out")?
}
/// Read one bounded event frame, allowing an idle stream to wait indefinitely.
/// A dedicated reader task should own the stream, since cancelling this future
/// may leave a partially consumed frame.
pub async fn read_event_json<T: DeserializeOwned>(stream: &mut quinn::RecvStream) -> Result<T> {
    read_event_json_or_end(stream)
        .await?
        .ok_or_else(|| quinn::ReadExactError::FinishedEarly(0).into())
}
/// Read an event, or return `None` when the peer finishes between frames.
/// A finish after any frame bytes, or a reset, is still an error.
/// Like [`read_event_json`], this waits indefinitely and may consume part of
/// a frame if cancelled.
pub async fn read_event_json_or_end<T: DeserializeOwned>(
    stream: &mut quinn::RecvStream,
) -> Result<Option<T>> {
    read_bounded(stream, MAX_CONTROL).await
}

pub async fn read_bounded<T: DeserializeOwned>(
    stream: &mut quinn::RecvStream,
    limit: usize,
) -> Result<Option<T>> {
    read_bounded_frame(stream, limit)
        .await?
        .map(|frame| serde_json::from_slice(&frame).map_err(Into::into))
        .transpose()
}

/// Read a frame whose caller needs to apply a tighter limit after decoding its action.
pub async fn read_bounded_frame(
    stream: &mut quinn::RecvStream,
    limit: usize,
) -> Result<Option<Vec<u8>>> {
    let mut length = [0u8; 4];
    match stream.read_exact(&mut length).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > limit {
        bail!("invalid control message length");
    }
    let mut data = vec![0u8; length];
    stream.read_exact(&mut data).await?;
    Ok(Some(data))
}
/// The host removed this device. Pair again to connect. Returned (inside `anyhow`)
/// by `request` when the host answers with the typed refusal `revoked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revoked;
impl std::fmt::Display for Revoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Access removed by the host")
    }
}
impl std::error::Error for Revoked {}

/// Exit code of `myclient` when the host removed this device.
pub const REVOKED_EXIT_CODE: i32 = 78;

/// The old screen receives this close reason prefix followed by the new device's name.
pub const CONTINUED_ON: &[u8] = b"continued on ";
/// Exit code of `myclient` when the game continues on another device.
pub const CONTINUED_EXIT_CODE: i32 = 79;

pub fn continued_on(reason: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(reason.strip_prefix(CONTINUED_ON)?).ok()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// Whether a failure from `request` is the host's `revoked` refusal.
pub fn is_revoked(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Revoked>().is_some()
}

/// Decode a control reply, mapping the typed `revoked` refusal to [`Revoked`].
/// Tagged pairing replies carry `type` and are never taken for it.
pub fn decode_reply<R: DeserializeOwned>(value: serde_json::Value) -> Result<R> {
    if value.get("ok") == Some(&serde_json::Value::Bool(false))
        && value.get("type").is_none()
        && value.get("reason").and_then(serde_json::Value::as_str) == Some("revoked")
    {
        return Err(Revoked.into());
    }
    Ok(serde_json::from_value(value)?)
}
pub async fn request<T: Serialize, R: DeserializeOwned>(
    connection: &quinn::Connection,
    value: &T,
) -> Result<R> {
    request_bounded(connection, value, MAX_CONTROL).await
}

pub const STREAM_DELIVERY_CAPABILITY: &str = "stream-delivery-v2";
pub const STREAM_STATS_CAPABILITY: &str = "stream-stats-v1";
/// The host can send Reed-Solomon video parity (`fec_rs`) to a receiver that asks with `fec_rs`.
pub const FEC_RS_CAPABILITY: &str = "fec-rs-v1";
/// The host reads the receiver's `audio_fec` choice and sends Reed-Solomon 4 + 2 audio parity
/// for `audio_fec: true`; a receiver without the field keeps XOR audio following `fec`.
pub const AUDIO_FEC_RS_CAPABILITY: &str = "audio-fec-rs-v1";
/// The host stamps video frames with its encode time (`MGS4` header) for a receiver that sends
/// `frame_timing: true`.
pub const FRAME_TIMING_CAPABILITY: &str = "frame-timing-v1";
/// The host stamps video data with capture and encode time (`MGS5`) for `frame_timing_v2: true`.
pub const FRAME_TIMING_V2_CAPABILITY: &str = "frame-timing-v2";
/// The host merges receiver drop reports (`CONTROL_DROPS`) into its incident list.
pub const DROP_EVENTS_CAPABILITY: &str = "drop-events-v1";
/// The host takes `fps_millis`, a fractional frame rate, in the stream capabilities.
pub const FRACTIONAL_FPS_CAPABILITY: &str = "fractional-fps-v1";
/// Host: takes `receiver_capabilities`. Receiver listing it: HDR streams send `hdr_metadata`.
pub const HDR_METADATA_CAPABILITY: &str = "hdr-metadata-v1";
/// Host: takes `full_range` in the launch video offer and says `video.full_range` in the
/// reply. Receiver listing it in `receiver_capabilities`: reads that flag.
pub const FULL_RANGE_CAPABILITY: &str = "full-range-v1";
/// Host: takes `ten_bit_sdr` in the launch video offer; ten-bit SDR is `video.ten_bit`.
pub const TEN_BIT_SDR_CAPABILITY: &str = "ten-bit-sdr-v1";
/// Host: changes codec live, steps codecs down on encoder failure and takes
/// `session.decoder_failed`. Receiver listing it in `receiver_capabilities`: `stream.format`
/// may carry `codec` and `hdr`, and it rebuilds its decoder for them.
pub const LIVE_FORMAT_CAPABILITY: &str = "live-format-v1";

/// Host: sends a `capture.status` waiting event while the game draws its first picture.
/// A receiver listing this capability holds its no-video timer while it waits.
pub const CAPTURE_FALLBACK_CAPABILITY: &str = "capture-fallback-v1";

/// Host: takes `CONTROL_FRAMES_LOST` and repairs loss without a keyframe where the encoder
/// can (an IDR elsewhere). Receiver listing it in `receiver_capabilities`: it will send that
/// message, so the encoder keeps older reference frames for it.
pub const REF_INVALIDATE_CAPABILITY: &str = "ref-invalidate-v1";

/// Receiver listing it beside `ref-invalidate-v1` in `receiver_capabilities`: the owner chose
/// intra refresh, so an encoder that can answers a loss report with a rolling refresh in
/// place of reference invalidation. A host that cannot ignores the entry.
pub const INTRA_REFRESH_CAPABILITY: &str = "intra-refresh-v1";

/// Receiver listing `chroma-444-<codec>` (`h264`, `hevc`, `av1`) in `receiver_capabilities`:
/// its decoder plays 4:4:4 for that codec and `streaming.chroma` asks for it. A host that
/// can encode it sends 4:4:4; any other host ignores the entry.
pub const CHROMA_444_PREFIX: &str = "chroma-444-";
/// Receiver listing `decode-slices-<n>` in `receiver_capabilities`: it decodes in software
/// and wants n slices (AV1 tiles) per frame. Without it the host keeps one slice.
pub const DECODE_SLICES_PREFIX: &str = "decode-slices-";
/// Host: settles a per-session UDP datagram size for a receiver that asks for one.
pub const PACKET_SIZE_CAPABILITY: &str = "packet-size-v1";
/// Receiver listing `max-packet-<n>` in `receiver_capabilities`: it takes UDP datagrams of
/// up to n bytes. Over 1200 the host uses it only on a LAN route after a confirmed probe;
/// under 1200 at once. Without it, and for any older host, datagrams stay 1200 bytes.
pub const MAX_PACKET_PREFIX: &str = "max-packet-";
/// Receiver listing `max-mbps-<n>` in `receiver_capabilities`: the most Mbps Automatic bitrate
/// may send it (`streaming.max_bitrate`). A manual rate is not bound by it; an older host
/// ignores the entry, an older receiver lists none.
pub const MAX_BITRATE_PREFIX: &str = "max-mbps-";

/// Host: reads `decode`, the receiver's decoder summary, in the launch video offer.
pub const VIDEO_OFFER_DECODE_CAPABILITY: &str = "video-offer-decode-v1";

/// Whether a host's `status` lists `capability`.
pub(crate) fn lists(status: &Value, capability: &str) -> bool {
    status["server_capabilities"]
        .as_array()
        .is_some_and(|caps| caps.iter().any(|cap| cap == capability))
}

fn drop_fields(object: Option<&mut Value>, fields: &[&str]) {
    if let Some(object) = object.and_then(Value::as_object_mut) {
        for field in fields {
            object.remove(*field);
        }
    }
}

/// Whether a launch carries `ten_bit_sdr`, `full_range` or `decode` in its video offer.
pub fn wants_colour_options(action: &Value) -> bool {
    let quality = &action["stream_target"]["quality"];
    quality["ten_bit_sdr"] == true
        || quality["full_range"] == true
        || quality.get("decode").is_some()
}

/// Drop the colour options and the decode summary of the launch video offer that the host's
/// `status` does not list: older hosts refuse unknown offer fields.
pub fn omit_unsupported_colour_options(action: &mut Value, status: &Value) {
    let quality = &mut action["stream_target"]["quality"];
    for (field, capability) in [
        ("ten_bit_sdr", TEN_BIT_SDR_CAPABILITY),
        ("full_range", FULL_RANGE_CAPABILITY),
        ("decode", VIDEO_OFFER_DECODE_CAPABILITY),
    ] {
        if !lists(status, capability) {
            drop_fields(Some(&mut *quality), &[field]);
        }
    }
}

/// Host: takes `follow_game` in the launch `stream_target`: the game's
/// Resolution is Follow the game, the target's size is the device's full screen.
pub const FOLLOW_LAUNCH_CAPABILITY: &str = "follow-launch-v1";

/// Host: takes `screen`, the device's full screen, in the launch `stream_target`.
pub const LAUNCH_SCREEN_CAPABILITY: &str = "launch-screen-v1";

/// Drop the launch's `follow_game` and `screen` for a host whose `status` does not list them:
/// older hosts refuse unknown target fields.
pub fn omit_unsupported_follow(action: &mut Value, status: &Value) {
    let target = &mut action["stream_target"];
    if !lists(status, FOLLOW_LAUNCH_CAPABILITY) {
        drop_fields(Some(&mut *target), &["follow_game"]);
    }
    if !lists(status, LAUNCH_SCREEN_CAPABILITY) {
        drop_fields(Some(target), &["screen"]);
    }
}

/// Host: takes `audio_channels` (6 or 8) in `host_output` and the stream capabilities.
pub const AUDIO_LAYOUT_CAPABILITY: &str = "audio-layout-v1";
/// Host: takes `audio_passthrough` in the stream capabilities and may answer with the
/// `ac3` or `eac3` audio codec.
pub const AUDIO_BITSTREAM_CAPABILITY: &str = "audio-bitstream-v1";

/// Host: takes `audio_frame_ms` (5 or 10) in the stream capabilities and says the Opus
/// frame duration it sends in `audio_frame_ms`; without it every frame is 5 ms.
pub const AUDIO_FRAME_CAPABILITY: &str = "audio-frame-v1";
/// Host: takes `audio: false` in the stream capabilities, then sends no audio and says
/// `audio_off: true`.
pub const AUDIO_OFF_CAPABILITY: &str = "audio-off-v1";

/// Drop the audio frame and audio off fields for a host that does not `list` them; older
/// hosts refuse unknown fields.
pub fn omit_unsupported_audio_stream_fields(action: &mut Value, listed: impl Fn(&str) -> bool) {
    if !listed(AUDIO_FRAME_CAPABILITY) {
        drop_fields(action.get_mut("capabilities"), &["audio_frame_ms"]);
    }
    if !listed(AUDIO_OFF_CAPABILITY) {
        drop_fields(action.get_mut("capabilities"), &["audio"]);
    }
}

/// The request asks for a surround layout or a Dolby bitstream.
pub fn wants_audio_output(action: &Value) -> bool {
    !action["host_output"]["audio_channels"].is_null()
        || !action["capabilities"]["audio_channels"].is_null()
        || !action["capabilities"]["audio_passthrough"].is_null()
}

/// Drop the sound layout and bitstream fields the host's `status` does not list; older
/// hosts refuse unknown fields. For a receiver that sends `host_output` only to ask for
/// the layout: without the layout capability the whole object goes.
pub fn omit_unsupported_audio_output(action: &mut Value, status: &Value) {
    if !lists(status, AUDIO_LAYOUT_CAPABILITY) {
        drop_fields(Some(&mut *action), &["host_output"]);
        drop_fields(action.get_mut("capabilities"), &["audio_channels"]);
    }
    if !lists(status, AUDIO_BITSTREAM_CAPABILITY) {
        drop_fields(action.get_mut("capabilities"), &["audio_passthrough"]);
    }
}

/// Send `fps_millis` only to hosts advertising fractional rates; older hosts refuse unknown fields.
pub fn omit_fractional_fps_field(action: &mut Value) {
    drop_fields(action.get_mut("capabilities"), &["fps_millis"]);
}

/// Send these optional receiver fields only to hosts advertising stream stats.
pub fn omit_stream_stats_fields(action: &mut Value) {
    drop_fields(
        action.get_mut("capabilities"),
        &["fec_adaptive", "media_sequence"],
    );
}

/// Send `decoders` and `receiver_capabilities` only to a host that lists
/// [`HDR_METADATA_CAPABILITY`]: a 0.30.0 host lists stream stats and refuses both as unknown.
pub fn omit_unsupported_receiver_fields(action: &mut Value, listed: impl Fn(&str) -> bool) {
    if !listed(HDR_METADATA_CAPABILITY) {
        drop_fields(
            action.get_mut("capabilities"),
            &["decoders", "receiver_capabilities"],
        );
    }
}

/// Ask for Reed-Solomon parity only from a host listing [`FEC_RS_CAPABILITY`]: an older
/// host refuses the unknown field.
pub fn omit_fec_rs_field(action: &mut Value) {
    drop_fields(action.get_mut("capabilities"), &["fec_rs"]);
}

/// Send the audio FEC choice only to a host listing [`AUDIO_FEC_RS_CAPABILITY`]: an older host
/// refuses the unknown field.
pub fn omit_audio_fec_field(action: &mut Value) {
    drop_fields(action.get_mut("capabilities"), &["audio_fec"]);
}

/// Opt in only to the timing formats listed by the host.
pub fn set_frame_timing_fields(action: &mut Value, v1: bool, v2: bool) {
    if let Some(capabilities) = action
        .get_mut("capabilities")
        .and_then(Value::as_object_mut)
    {
        for (field, supported) in [("frame_timing", v1), ("frame_timing_v2", v2)] {
            if supported {
                capabilities.insert(field.into(), Value::Bool(true));
            } else {
                capabilities.remove(field);
            }
        }
    }
}

const STREAM_DELIVERY_FIELDS: [&str; 10] = [
    "video_transport",
    "recovery_codecs",
    "frame_cap",
    "pacing",
    "fec_adaptive",
    "media_sequence",
    "fec_rs",
    "audio_fec",
    "frame_timing",
    "frame_timing_v2",
];

pub fn has_stream_delivery_fields(action: &Value) -> bool {
    STREAM_DELIVERY_FIELDS
        .iter()
        .any(|key| action["capabilities"].get(key).is_some())
}

pub fn omit_stream_delivery_fields(action: &mut Value) {
    drop_fields(action.get_mut("capabilities"), &STREAM_DELIVERY_FIELDS);
}

fn rejects_stream_delivery_field(reply: &Value) -> bool {
    if reply["ok"] != false {
        return false;
    }
    [
        &reply["message"],
        &reply["error"],
        &reply["error"]["message"],
    ]
    .iter()
    .filter_map(|value| value.as_str())
    .filter_map(|message| message.split_once("unknown field ").map(|(_, field)| field))
    .map(|field| field.trim_start_matches(['`', '"', '\'']))
    .filter_map(|field| {
        field
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
    })
    .any(|field| STREAM_DELIVERY_FIELDS.contains(&field))
}

/// Older hosts can close control on unknown fields before replying. Use their
/// status capability list, and retry once if a host explicitly refuses a field.
pub async fn request_stream(
    connection: &quinn::Connection,
    mut value: Value,
    supports_delivery: bool,
) -> Result<Value> {
    if !supports_delivery {
        omit_stream_delivery_fields(&mut value["action"]);
    }
    let response = request(connection, &value).await?;
    if has_stream_delivery_fields(&value["action"]) && rejects_stream_delivery_field(&response) {
        omit_stream_delivery_fields(&mut value["action"]);
        return request(connection, &value).await;
    }
    Ok(response)
}

pub async fn request_bounded<T: Serialize, R: DeserializeOwned>(
    connection: &quinn::Connection,
    value: &T,
    limit: usize,
) -> Result<R> {
    tokio::time::timeout(CONTROL_TIMEOUT, async {
        let (mut send, mut recv) = connection.open_bi().await?;
        write_bounded(&mut send, value, limit).await?;
        send.finish()?;
        decode_reply(
            read_bounded(&mut recv, limit)
                .await?
                .context("missing control reply")?,
        )
    })
    .await
    .context("control request timed out")?
}

#[cfg(test)]
mod tests {
    #[test]
    fn frame_timing_fields_follow_the_hosts_capabilities() {
        use super::*;
        use serde_json::json;
        for (v1, v2, expected) in [
            (false, false, json!({"fec":true})),
            (true, false, json!({"fec":true,"frame_timing":true})),
            (false, true, json!({"fec":true,"frame_timing_v2":true})),
            (
                true,
                true,
                json!({"fec":true,"frame_timing":true,"frame_timing_v2":true}),
            ),
        ] {
            let mut action = json!({"capabilities":{"fec":true,"frame_timing_v2":false}});
            set_frame_timing_fields(&mut action, v1, v2);
            assert_eq!(action["capabilities"], expected);
        }
        let mut v2 = json!({"capabilities":{"frame_timing_v2":true}});
        assert!(has_stream_delivery_fields(&v2));
        assert!(rejects_stream_delivery_field(
            &json!({"ok":false,"message":"unknown field `frame_timing_v2`"})
        ));
        omit_stream_delivery_fields(&mut v2);
        assert_eq!(v2["capabilities"], json!({}));
    }

    #[test]
    fn audio_frame_and_audio_off_reach_only_a_host_listing_them() {
        use super::*;
        use serde_json::json;
        let stream = json!({"type":"stream","capabilities":{"codecs":["h264"],"audio_frame_ms":10,"audio":false}});
        let mut old = stream.clone();
        omit_unsupported_audio_stream_fields(&mut old, |_| false);
        assert_eq!(old["capabilities"], json!({"codecs":["h264"]}));
        let mut new = stream.clone();
        omit_unsupported_audio_stream_fields(&mut new, |c| {
            c == AUDIO_FRAME_CAPABILITY || c == AUDIO_OFF_CAPABILITY
        });
        assert_eq!(new, stream);
    }
    #[test]
    fn sound_layout_and_bitstream_go_only_to_hosts_listing_them() {
        use serde_json::json;
        let launch = json!({"type":"launch","host_output":{"show_local":false,"local_audio":false,"audio_channels":6}});
        let stream = json!({"type":"stream","capabilities":{"codecs":["h264"],"audio_channels":6,"audio_passthrough":["ac3"]}});
        assert!(super::wants_audio_output(&launch) && super::wants_audio_output(&stream));
        assert!(!super::wants_audio_output(
            &json!({"type":"stream","capabilities":{"codecs":["h264"]}})
        ));
        let with = |action: &serde_json::Value, caps: serde_json::Value| {
            let mut action = action.clone();
            super::omit_unsupported_audio_output(&mut action, &json!({"server_capabilities":caps}));
            action
        };
        // An old host gets neither; the launch then carries no host_output at all.
        assert_eq!(with(&launch, json!([])), json!({"type":"launch"}));
        assert_eq!(
            with(&stream, json!([])),
            json!({"type":"stream","capabilities":{"codecs":["h264"]}})
        );
        // A surround host without the bitstream keeps the layout only.
        let layout = json!([super::AUDIO_LAYOUT_CAPABILITY]);
        assert_eq!(with(&launch, layout.clone()), launch);
        assert_eq!(
            with(&stream, layout)["capabilities"],
            json!({"codecs":["h264"],"audio_channels":6})
        );
        let both = json!([
            super::AUDIO_LAYOUT_CAPABILITY,
            super::AUDIO_BITSTREAM_CAPABILITY
        ]);
        assert_eq!(with(&stream, both), stream);
    }
    #[test]
    fn follow_game_goes_only_to_a_host_that_lists_it() {
        let launch = serde_json::json!({"type":"launch","stream_target":{"width":3840,"height":2160,"fps":60,"follow_game":true}});
        let mut new = launch.clone();
        super::omit_unsupported_follow(
            &mut new,
            &serde_json::json!({"server_capabilities":[super::FOLLOW_LAUNCH_CAPABILITY]}),
        );
        assert_eq!(new, launch);
        let mut old = launch;
        super::omit_unsupported_follow(&mut old, &serde_json::json!({"server_capabilities":[]}));
        assert!(old["stream_target"].get("follow_game").is_none());
        assert_eq!(old["stream_target"]["width"], 3840);
    }

    #[test]
    fn the_launch_screen_goes_only_to_a_host_that_lists_it() {
        let launch = serde_json::json!({"type":"launch","stream_target":{"width":1280,"height":720,"fps":60,"screen":[3840,2160]}});
        let mut new = launch.clone();
        super::omit_unsupported_follow(
            &mut new,
            &serde_json::json!({"server_capabilities":[super::LAUNCH_SCREEN_CAPABILITY]}),
        );
        assert_eq!(new, launch);
        let mut old = launch;
        super::omit_unsupported_follow(&mut old, &serde_json::json!({"server_capabilities":[]}));
        assert!(old["stream_target"].get("screen").is_none());
    }

    #[test]
    fn colour_options_go_only_to_hosts_listing_them() {
        let launch = serde_json::json!({"type":"launch","stream_target":{"quality":{"h264":true,"ten_bit_sdr":true,"full_range":true,"decode":{"software":true}}}});
        assert!(super::wants_colour_options(&launch));
        let mut old = launch.clone();
        super::omit_unsupported_colour_options(
            &mut old,
            &serde_json::json!({"server_capabilities":["stream-delivery-v2"]}),
        );
        assert_eq!(
            old["stream_target"]["quality"],
            serde_json::json!({"h264":true})
        );
        assert!(!super::wants_colour_options(&old));
        let mut new = launch.clone();
        super::omit_unsupported_colour_options(
            &mut new,
            &serde_json::json!({"server_capabilities":["ten-bit-sdr-v1","full-range-v1","video-offer-decode-v1"]}),
        );
        assert_eq!(new, launch);
    }
    use super::*;

    #[test]
    fn continued_on_reads_the_device() {
        assert_eq!(
            continued_on(b"continued on Phone").as_deref(),
            Some("Phone")
        );
        assert_eq!(continued_on(b"continued on "), None);
        assert_eq!(continued_on(b"stream failed"), None);
        assert_eq!(continued_on(b"continued on \xff"), None);
        assert_eq!(CONTINUED_EXIT_CODE, 79);
        assert_ne!(CONTINUED_EXIT_CODE, REVOKED_EXIT_CODE);
        assert!(!(80..=85).contains(&CONTINUED_EXIT_CODE));
    }
}

#[cfg(test)]
#[test]
fn a_host_with_only_delivery_v2_gets_legacy_fec_and_no_sequence_opt_in() {
    let mut action = serde_json::json!({"type":"stream","capabilities":{
        "fec":true,"fec_adaptive":true,"media_sequence":true,"video_transport":"quic"
    }});
    omit_stream_stats_fields(&mut action);
    assert_eq!(
        action["capabilities"],
        serde_json::json!({"fec":true,"video_transport":"quic"})
    );
}

#[cfg(test)]
#[test]
fn a_0_30_host_gets_no_decoder_report_and_no_receiver_list() {
    use serde_json::json;
    let stream = json!({"type":"stream","capabilities":{
        "codecs":["h264"],"fec_adaptive":true,
        "decoders":[{"codec":"h264","hardware":true}],
        "receiver_capabilities":["media-aead-v1"]
    }});
    // What 0.30.0 lists: stream stats, so the stats strip never runs for it.
    let released = [
        "quality",
        STREAM_DELIVERY_CAPABILITY,
        STREAM_STATS_CAPABILITY,
    ];
    let mut old = stream.clone();
    omit_unsupported_receiver_fields(&mut old, |name| released.contains(&name));
    assert_eq!(
        old["capabilities"],
        json!({"codecs":["h264"],"fec_adaptive":true})
    );
    let mut new = stream.clone();
    omit_unsupported_receiver_fields(&mut new, |name| name == HDR_METADATA_CAPABILITY);
    assert_eq!(new, stream);
    // The stats strip leaves both to that check.
    omit_stream_stats_fields(&mut new);
    assert_eq!(
        new["capabilities"]["decoders"],
        stream["capabilities"]["decoders"]
    );
}
