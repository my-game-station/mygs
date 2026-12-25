//! Android's screen, decoder and stream preference facts (`playing_display`) turned into
//! the launch `stream_target` and stream `capabilities` desktop receivers send.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Codec {
    H264,
    Hevc,
    Av1,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum LossRecovery {
    #[default]
    Request,
    Wait,
    /// Request, and with a host listing `ref-invalidate-v1` lost frames are reported.
    Invalidate,
    /// Invalidate, and the host is asked to answer a report with an intra refresh wave.
    IntraRefresh,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum VideoTransport {
    #[default]
    Udp,
    Quic,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum FrameCap {
    #[default]
    Single,
    Off,
}

fn default_fec() -> Option<bool> {
    Some(true)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlayingDisplay {
    current: [u32; 2],
    /// The screen's physical pixels: listed as `screen-<W>x<H>` beside `resolution-follow-v1`.
    #[serde(default)]
    screen: Option<[u32; 2]>,
    /// The game's Resolution is Follow the game: the launch asks for the full screen and
    /// `follow_game` (`follow-launch-v1`).
    #[serde(default)]
    follow_game: bool,
    supported: Vec<[u32; 3]>,
    /// Decodable in SDR at the chosen size, in the device's order. Absent means H264 only.
    codecs: Option<Vec<Codec>>,
    /// HDR is wanted and the screen shows HDR10.
    #[serde(default)]
    hdr: bool,
    /// Decodable in ten-bit HDR10. Absent means the HEVC and AV1 entries of `codecs`.
    hdr_codecs: Option<Vec<Codec>>,
    preferred_codec: Option<Codec>,
    bitrate_kbps: Option<u32>,
    adaptive_bitrate: Option<bool>,
    /// `streaming.max_bitrate`: the most Mbps Automatic bitrate may use here. Absent
    /// leaves it to the host.
    max_bitrate_mbps: Option<u32>,
    max_fps: Option<u32>,
    /// The screen's exact rate x1000 (59940 for 59.94 Hz); kept only when it rounds up to the chosen rate.
    fps_millis: Option<u32>,
    max_height: Option<u32>,
    /// Wanted audio codec (Opus or raw PCM; this device plays both). Absent keeps the host's.
    #[serde(default)]
    audio_codec: Option<mss_audio::AudioCodec>,
    /// Explicit null keeps the host's FEC setting.
    #[serde(default = "default_fec")]
    fec: Option<bool>,
    fec_adaptive: Option<bool>,
    fec_scheme: Option<String>,
    /// streaming.audio_fec; absent is On.
    audio_fec: Option<bool>,
    video_transport: Option<VideoTransport>,
    loss_recovery: Option<LossRecovery>,
    late_window_ms: Option<u64>,
    early_loss: Option<bool>,
    frame_cap: Option<FrameCap>,
    pacing: Option<bool>,
    /// `streaming.ten_bit_sdr` and `streaming.full_range`: asked of the host in the launch offer.
    #[serde(default)]
    ten_bit_sdr: bool,
    #[serde(default)]
    full_range: bool,
    /// What each decoder really plays (codec, ten_bit, max size and rate, hardware); the host
    /// reads it, this crate only forwards it.
    #[serde(default)]
    decoders: Vec<Value>,
    /// Codecs whose decoder reports 4:4:4, sent only while `streaming.chroma` is 4:4:4
    /// Absent is 4:2:0, today's stream.
    #[serde(default)]
    chroma_444: Vec<Codec>,
    /// `streaming.packet_size`: `auto` or a smaller size in bytes. Absent or
    /// `standard` keeps 1200-byte UDP datagrams.
    packet_size: Option<String>,
    /// `streaming.audio`: false asks for no audio. Absent is on, today's stream.
    audio: Option<bool>,
    /// `streaming.audio_frame`: 5 or 10 ms Opus frames. Absent is 5.
    audio_frame_ms: Option<u8>,
    /// `streaming.media_encryption`: `auto` (absent), `on` or `off`.
    media_encryption: Option<String>,
    /// The surround layout to ask for, 6 (5.1) or 8 (7.1): the owner's Sound layout cut to
    /// what the output plays as PCM. Absent is stereo, today's stream.
    audio_channels: Option<u8>,
    /// Dolby bitstreams (`ac3`, `eac3`) the output passes through, listed only when the
    /// owner chose Dolby and no output plays multichannel PCM.
    #[serde(default)]
    audio_passthrough: Vec<mss_audio::AudioCodec>,
}

/// `resolution-follow-v1`: this receiver reads `resolution.status` and asks the question.
pub(crate) const RESOLUTION_FOLLOW_CAPABILITY: &str = "resolution-follow-v1";

fn distinct(codecs: &[Codec]) -> bool {
    codecs
        .iter()
        .enumerate()
        .all(|(i, c)| !codecs[..i].contains(c))
}

/// The launch offer's `decode` (the host's `receiver_caps::DecodeSummary`) from the decoder
/// report: only the flags that are set, and None when none is, so the offer stays as before.
fn decode_summary(decoders: &[Value]) -> Option<Value> {
    let av1 = |ten_bit: bool| {
        decoders.iter().any(|d| {
            d["codec"] == "av1"
                && d["ten_bit"].as_bool().unwrap_or(false) == ten_bit
                && d["hardware"] == true
        })
    };
    let software = !decoders.is_empty() && decoders.iter().all(|d| d["hardware"] == false);
    let summary: serde_json::Map<_, _> = [
        ("av1_hardware", av1(false)),
        ("hdr_av1_hardware", av1(true)),
        ("software", software),
    ]
    .into_iter()
    .filter(|(_, on)| *on)
    .map(|(key, _)| (key.to_owned(), json!(true)))
    .collect();
    (!summary.is_empty()).then_some(Value::Object(summary))
}

pub(crate) fn apply(action: &mut Value) -> anyhow::Result<()> {
    let Some(display) = action
        .as_object_mut()
        .and_then(|action| action.remove("playing_display"))
    else {
        return Ok(());
    };
    let display: PlayingDisplay = serde_json::from_value(display)?;
    let codecs = display.codecs.unwrap_or_else(|| vec![Codec::H264]);
    anyhow::ensure!(
        !codecs.is_empty() && distinct(&codecs),
        "invalid decoder codecs"
    );
    let hdr_codecs = display.hdr_codecs.unwrap_or_else(|| {
        codecs
            .iter()
            .copied()
            .filter(|c| *c != Codec::H264)
            .collect()
    });
    anyhow::ensure!(
        distinct(&hdr_codecs) && !hdr_codecs.contains(&Codec::H264),
        "invalid HDR decoder codecs"
    );
    anyhow::ensure!(
        display
            .preferred_codec
            .is_none_or(|c| codecs.contains(&c) || display.hdr && hdr_codecs.contains(&c)),
        "preferred codec is not decodable"
    );
    anyhow::ensure!(
        display
            .bitrate_kbps
            .is_none_or(|b| (1000..=360_000).contains(&b)),
        "bitrate must be 1000..=360000 kbps"
    );
    let adaptive = display
        .adaptive_bitrate
        .unwrap_or(display.bitrate_kbps.is_none());
    anyhow::ensure!(
        !(adaptive && display.bitrate_kbps.is_some()),
        "adaptive bitrate needs an automatic bitrate"
    );
    anyhow::ensure!(
        display.max_fps.is_none_or(|f| (30..=240).contains(&f))
            && display.max_height.is_none_or(|h| (64..=8192).contains(&h)),
        "invalid stream caps"
    );
    anyhow::ensure!(
        display
            .late_window_ms
            .is_none_or(|ms| (20..=200).contains(&ms)),
        "late window must be 20..=200 ms"
    );
    anyhow::ensure!(
        display.decoders.len() <= 16 && display.decoders.iter().all(Value::is_object),
        "invalid decoder report"
    );
    anyhow::ensure!(
        display.audio_channels.is_none_or(|n| matches!(n, 6 | 8))
            && display.audio_passthrough.len() <= 2
            && display.audio_passthrough.iter().all(|c| c.is_bitstream()),
        "invalid audio output"
    );
    anyhow::ensure!(
        display.audio_frame_ms.is_none_or(|ms| matches!(ms, 5 | 10)),
        "audio packet length must be 5 or 10 ms"
    );
    let modes: Vec<_> = display
        .supported
        .into_iter()
        .filter(|[w, h, fps]| {
            [w, h]
                .into_iter()
                .all(|n| (64..=8192).contains(n) && n.is_multiple_of(2))
                && (30..=240).contains(fps)
                && display.max_height.is_none_or(|cap| *w.min(h) <= cap)
        })
        .collect();
    let wanted = if display.follow_game {
        display.screen.unwrap_or(display.current)
    } else {
        display.current
    };
    let [width, height] =
        mss_transport::display::closest_resolution(wanted, modes.iter().map(|&[w, h, _]| [w, h]))
            .ok_or_else(|| anyhow::anyhow!("missing screen mode"))?;
    let fps = modes
        .into_iter()
        .filter_map(|[w, h, fps]| ([w, h] == [width, height]).then_some(fps))
        .max()
        .ok_or_else(|| anyhow::anyhow!("no supported decoding mode"))?
        .min(display.max_fps.unwrap_or(u32::MAX));
    // A chosen codec narrows everything to it, as myclient's --codec does.
    let wanted = |c: &Codec| display.preferred_codec.is_none_or(|p| p == *c);
    let sdr: Vec<_> = codecs.into_iter().filter(wanted).collect();
    // Ten-bit SDR needs the same Main 10 / AV1 10-bit decoders HDR does.
    let hdr_codecs_sdr: Vec<_> = if display.ten_bit_sdr && !display.hdr {
        hdr_codecs.iter().filter(|c| wanted(c)).cloned().collect()
    } else {
        Vec::new()
    };
    let ten_bit: Vec<_> = if display.hdr {
        hdr_codecs.into_iter().filter(wanted).collect()
    } else {
        Vec::new()
    };
    // HDR when possible: no ten-bit decoder for the choice means SDR, never a refusal.
    let hdr = !ten_bit.is_empty();
    match action["type"].as_str() {
        Some("launch") => {
            let ten_bit_sdr = display.ten_bit_sdr && !hdr && !hdr_codecs_sdr.is_empty();
            action["stream_target"] = json!({
                "width": width, "height": height, "fps": fps,
                "quality": {
                    "h264": sdr.contains(&Codec::H264),
                    "hevc": sdr.contains(&Codec::Hevc),
                    "av1": sdr.contains(&Codec::Av1),
                    "hdr": hdr,
                    "hdr_hevc": ten_bit.contains(&Codec::Hevc) || (ten_bit_sdr && hdr_codecs_sdr.contains(&Codec::Hevc)),
                    "hdr_av1": ten_bit.contains(&Codec::Av1) || (ten_bit_sdr && hdr_codecs_sdr.contains(&Codec::Av1)),
                    "bitrate_kbps": display.bitrate_kbps,
                    "adaptive": adaptive,
                },
            });
            // The game's sink is made at launch: surround for PCM, 5.1 for a Dolby bitstream.
            // Both output flags off, as a desktop receiver asking for surround sends them.
            let passthrough = (!display.audio_passthrough.is_empty()).then_some(6);
            if let Some(channels) = display.audio_channels.or(passthrough) {
                action["host_output"] = json!({
                    "show_local": false, "local_audio": false, "audio_channels": channels,
                });
            }
            // Old hosts refuse unknown offer fields; the bridge drops these for them.
            if display.follow_game {
                action["stream_target"]["follow_game"] = json!(true);
            }
            // The game's screen whatever the stream size.
            if let Some([w, h]) = display
                .screen
                .filter(|s| s.iter().all(|n| (64..=16384).contains(n)))
            {
                action["stream_target"]["screen"] = json!([w.max(h), w.min(h)]);
            }
            if ten_bit_sdr {
                action["stream_target"]["quality"]["ten_bit_sdr"] = json!(true);
            }
            if display.full_range {
                action["stream_target"]["quality"]["full_range"] = json!(true);
            }
            // the host orders codecs by it; dropped for hosts that do not list it.
            if let Some(decode) = decode_summary(&display.decoders) {
                action["stream_target"]["quality"]["decode"] = decode;
            }
        }
        Some("stream" | "watch") => {
            let mut all = sdr;
            all.extend(
                ten_bit
                    .into_iter()
                    .filter(|c| !all.contains(c))
                    .collect::<Vec<_>>(),
            );
            let recovery = display.loss_recovery.unwrap_or_default();
            action["loss_recovery"] = json!(recovery);
            action["late_window_ms"] = json!(
                display
                    .late_window_ms
                    .unwrap_or(crate::delivery::VIDEO_WINDOW.as_millis() as u64)
            );
            action["early_loss"] = json!(display.early_loss.unwrap_or(true));
            let request_recovery = recovery != LossRecovery::Wait;
            let mut capabilities = json!({
                "codecs": all, "audio_codecs": ["opus", "raw_pcm"],
                "max_width": width, "max_height": height, "max_fps": fps,
                "hdr": hdr, "preferred_codec": display.preferred_codec,
                "bitrate_kbps": display.bitrate_kbps, "adaptive_bitrate": adaptive,
                "audio_codec": display.audio_codec, "fec": display.fec,
                "video_transport": display.video_transport.unwrap_or_default(),
                "frame_cap": display.frame_cap.unwrap_or_default(),
                "pacing": display.pacing.unwrap_or(true),
                "keyframe_requests": request_recovery, "media_sequence": true,
                "audio_fec": display.audio_fec.unwrap_or(true),
            });
            if let Some(millis) = display.fps_millis.filter(|m| m.div_ceil(1000) == fps) {
                capabilities["fps_millis"] = json!(millis);
            }
            if display.fec_adaptive == Some(true) && display.fec == Some(true) {
                capabilities["fec_adaptive"] = json!(true);
            }
            // Reed-Solomon video parity wherever the host offers it; "xor" is the switch back.
            if display.fec != Some(false) && display.fec_scheme.as_deref() != Some("xor") {
                capabilities["fec_rs"] = json!(true);
            }
            if request_recovery {
                capabilities["recovery_codecs"] = json!([Codec::H264, Codec::Hevc, Codec::Av1]);
            }
            if !display.decoders.is_empty() {
                capabilities["decoders"] = json!(display.decoders);
            }
            // The bridge drops these for a host that does not list them.
            if let Some(channels) = display.audio_channels {
                capabilities["audio_channels"] = json!(channels);
            }
            if !display.audio_passthrough.is_empty() {
                capabilities["audio_passthrough"] = json!(display.audio_passthrough);
            }
            // Only a change from today's stream is asked; the bridge drops both for older hosts.
            if display.audio == Some(false) {
                capabilities["audio"] = json!(false);
            }
            if display.audio_frame_ms == Some(10) {
                capabilities["audio_frame_ms"] = json!(10);
            }
            // The bridge adds these to `receiver_capabilities` for a host that takes them.
            let mut listed: Vec<_> = display
                .chroma_444
                .iter()
                .filter(|c| all.contains(c))
                .map(|c| {
                    format!(
                        "{}{}",
                        mss_transport::CHROMA_444_PREFIX,
                        json!(c).as_str().unwrap_or_default()
                    )
                })
                .collect();
            if recovery == LossRecovery::IntraRefresh {
                // A host honours it only beside the bridge's `ref-invalidate-v1`.
                listed.push(mss_transport::INTRA_REFRESH_CAPABILITY.into());
            }
            // Hosts without `packet-size-v1` ignore the entry and keep 1200.
            let packet = match display.packet_size.as_deref() {
                Some("auto") => Some(mss_transport::LARGE_PACKET),
                Some(size) => size.parse().ok(),
                None => None,
            };
            listed.extend(
                packet
                    .filter(|&size| size != mss_transport::STANDARD_PACKET)
                    .map(|size| format!("{}{size}", mss_transport::MAX_PACKET_PREFIX)),
            );
            // Hosts that do not read the entry ignore it and keep their own ceiling.
            listed.extend(
                display
                    .max_bitrate_mbps
                    .filter(|mbps| (1..=360).contains(mbps))
                    .map(|mbps| format!("{}{mbps}", mss_transport::MAX_BITRATE_PREFIX)),
            );
            // Auto lists sealed media; the host uses it only off a LAN route.
            listed.extend(mss_transport::media_aead_entries(
                display.media_encryption.as_deref(),
            ));
            // The stream follows the game's size up to this screen (GAME_RESOLUTION_FOLLOW.md);
            // hosts that do not read the entries ignore them.
            if let Some([w, h]) = display
                .screen
                .filter(|s| s.iter().all(|n| (64..=16384).contains(n)))
            {
                listed.push(RESOLUTION_FOLLOW_CAPABILITY.into());
                listed.push(format!("screen-{}x{}", w.max(h), w.min(h)));
            }
            if !listed.is_empty() {
                capabilities["receiver_capabilities"] = json!(listed);
            }
            action["capabilities"] = capabilities;
        }
        _ => anyhow::bail!("screen mode applies only to launch and stream"),
    }
    Ok(())
}

/// Clocked video arrives as whole access units: Annex-B for H264 and HEVC, OBU temporal
/// units for AV1. The legacy MPEG-TS demux is H264 only.
pub(crate) fn check_video(response: &Value, common_clock: bool) -> anyhow::Result<()> {
    let codec = response["video"]["codec"].as_str().unwrap_or("h264");
    if !common_clock {
        anyhow::ensure!(
            codec == "h264",
            "This host sent {codec} without the common capture clock; this device plays that only as H264"
        );
        return Ok(());
    }
    let container = match codec {
        "h264" | "hevc" => "annex_b",
        "av1" => "obu",
        _ => anyhow::bail!("unsupported video codec"),
    };
    anyhow::ensure!(
        response["video"]["container"] == container,
        "unsupported clocked video container"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(extra: Value) -> Value {
        let mut display = json!({
            "current": [1920, 1200],
            "supported": [[1280, 720, 60], [1920, 1080, 30], [2560, 1440, 60]]
        });
        display
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        display
    }

    fn run(kind: &str, extra: Value) -> anyhow::Result<Value> {
        let mut action = json!({"type": kind, "playing_display": display(extra)});
        apply(&mut action)?;
        assert!(action.get("playing_display").is_none());
        Ok(action)
    }

    #[test]
    fn older_host_stream_builder_omits_new_delivery_fields() {
        let full = run("stream", json!({"fec_adaptive":true})).unwrap();
        let mut earlier = full.clone();
        mss_transport::omit_stream_delivery_fields(&mut earlier);
        let mut restored = earlier.clone();
        for field in [
            "video_transport",
            "recovery_codecs",
            "frame_cap",
            "pacing",
            "fec_adaptive",
            "media_sequence",
            "fec_rs",
            "audio_fec",
        ] {
            assert!(earlier["capabilities"].get(field).is_none(), "{field}");
            restored["capabilities"][field] = full["capabilities"].get(field).unwrap().clone();
        }
        assert_eq!(restored, full);
    }

    #[test]
    fn a_watch_request_asks_for_what_a_stream_asks_for() {
        let mut watch = run("watch", json!({"fec_adaptive":true})).unwrap();
        let stream = run("stream", json!({"fec_adaptive":true})).unwrap();
        assert_eq!(watch["type"], "watch");
        watch["type"] = json!("stream");
        assert_eq!(watch, stream);
    }

    #[test]
    fn the_closest_decoder_mode_goes_to_launch_and_stream_with_h264_by_default() {
        let launch = run("launch", json!({})).unwrap();
        assert_eq!(
            launch["stream_target"],
            json!({"width":1920,"height":1080,"fps":30,"quality":{
                "h264":true,"hevc":false,"av1":false,"hdr":false,"hdr_hevc":false,
                "hdr_av1":false,"bitrate_kbps":null,"adaptive":true}})
        );
        let stream = run("stream", json!({})).unwrap();
        let caps = &stream["capabilities"];
        assert_eq!(caps["codecs"], json!(["h264"]));
        assert_eq!(
            [&caps["max_width"], &caps["max_height"], &caps["max_fps"]],
            [1920, 1080, 30]
        );
        assert_eq!(caps["hdr"], false);
        assert_eq!(caps["adaptive_bitrate"], true);
    }

    #[test]
    fn hdr_is_used_when_a_ten_bit_decoder_is_there_and_dropped_otherwise() {
        let hdr = json!({"codecs": ["h264", "hevc"], "hdr": true, "hdr_codecs": ["hevc"]});
        let launch = run("launch", hdr.clone()).unwrap();
        let quality = &launch["stream_target"]["quality"];
        assert!(
            quality["hdr"] == true && quality["hdr_hevc"] == true && quality["hdr_av1"] == false
        );
        let stream = run("stream", hdr).unwrap();
        assert_eq!(stream["capabilities"]["hdr"], true);
        // HDR wanted but H264 chosen: SDR, not a refusal.
        let h264 = json!({"codecs": ["h264", "hevc"], "hdr": true, "preferred_codec": "h264"});
        let stream = run("stream", h264.clone()).unwrap();
        assert_eq!(stream["capabilities"]["hdr"], false);
        assert_eq!(stream["capabilities"]["codecs"], json!(["h264"]));
        assert_eq!(stream["capabilities"]["preferred_codec"], "h264");
        let quality = run("launch", h264).unwrap()["stream_target"]["quality"].clone();
        assert!(quality["h264"] == true && quality["hevc"] == false && quality["hdr"] == false);
        // An HDR-only AV1 decoder still reaches the stream codecs.
        let av1 = json!({"codecs": ["h264"], "hdr": true, "hdr_codecs": ["av1"]});
        assert_eq!(
            run("stream", av1).unwrap()["capabilities"]["codecs"],
            json!(["h264", "av1"])
        );
    }

    #[test]
    fn the_launch_offer_carries_the_decode_summary_only_when_it_says_something() {
        let launch = |decoders: Value| {
            run(
                "launch",
                json!({"codecs": ["h264", "hevc", "av1"], "decoders": decoders}),
            )
            .unwrap()["stream_target"]["quality"]
                .clone()
        };
        // No report, or hardware HEVC only: the offer an older receiver sends.
        assert!(launch(json!([])).get("decode").is_none());
        let hevc = json!([{"codec":"hevc","max_width":3840,"max_height":2160,"max_fps":60,"hardware":true}]);
        assert!(launch(hevc).get("decode").is_none());
        let av1 = json!([
            {"codec":"av1","max_width":3840,"max_height":2160,"max_fps":60,"hardware":true},
            {"codec":"av1","ten_bit":true,"max_width":3840,"max_height":2160,"max_fps":60,"hardware":false}
        ]);
        assert_eq!(launch(av1)["decode"], json!({"av1_hardware": true}));
        let soft = json!([{"codec":"h264","max_width":1920,"max_height":1080,"max_fps":60,"hardware":false}]);
        assert_eq!(launch(soft)["decode"], json!({"software": true}));
        // The stream request never carries it.
        let stream = run(
            "stream",
            json!({"decoders": [{"codec":"h264","hardware":false}]}),
        )
        .unwrap();
        assert!(stream["capabilities"].get("decode").is_none());
    }

    #[test]
    fn ten_bit_sdr_and_full_range_are_asked_only_when_set_and_possible() {
        let off = run(
            "launch",
            json!({"codecs": ["h264", "hevc"], "hdr_codecs": ["hevc"]}),
        )
        .unwrap();
        let quality = &off["stream_target"]["quality"];
        assert!(quality.get("ten_bit_sdr").is_none() && quality.get("full_range").is_none());
        assert_eq!(quality["hdr_hevc"], false);
        let on = json!({"codecs": ["h264", "hevc"], "hdr_codecs": ["hevc"], "ten_bit_sdr": true, "full_range": true});
        let quality = run("launch", on).unwrap()["stream_target"]["quality"].clone();
        assert!(
            quality["ten_bit_sdr"] == true
                && quality["full_range"] == true
                && quality["hdr_hevc"] == true
                && quality["hdr"] == false
        );
        // No Main 10 decoder: no ten-bit request; full range does not need one.
        let none = json!({"codecs": ["h264", "hevc"], "hdr_codecs": [], "ten_bit_sdr": true, "full_range": true});
        let quality = run("launch", none).unwrap()["stream_target"]["quality"].clone();
        assert!(quality.get("ten_bit_sdr").is_none() && quality["full_range"] == true);
    }

    #[test]
    fn the_decoder_report_reaches_the_stream_capabilities_only_when_given() {
        let report = json!([{"codec":"hevc","ten_bit":true,"max_width":3840,"max_height":2160,"max_fps":60,"hardware":true}]);
        let with = run("stream", json!({"decoders": report})).unwrap();
        assert_eq!(with["capabilities"]["decoders"], report);
        let without = run("stream", json!({})).unwrap();
        assert!(without["capabilities"].get("decoders").is_none());
        assert!(run("stream", json!({"decoders": [1]})).is_err());
    }

    #[test]
    fn surround_and_dolby_reach_the_launch_and_the_stream_only_when_asked() {
        // Stereo, today's request: no host output, no audio fields.
        let launch = run("launch", json!({})).unwrap();
        assert!(launch.get("host_output").is_none());
        let caps = run("stream", json!({})).unwrap()["capabilities"].clone();
        assert!(caps.get("audio_channels").is_none() && caps.get("audio_passthrough").is_none());
        // Surround PCM: the session and the attachment ask for the layout.
        let wanted = json!({"audio_channels": 8});
        assert_eq!(
            run("launch", wanted.clone()).unwrap()["host_output"],
            json!({"show_local": false, "local_audio": false, "audio_channels": 8})
        );
        let caps = run("stream", wanted).unwrap()["capabilities"].clone();
        assert_eq!(caps["audio_channels"], 8);
        assert!(caps.get("audio_passthrough").is_none());
        // Dolby: a 5.1 session, and the passthrough list instead of PCM channels.
        let dolby = json!({"audio_passthrough": ["ac3", "eac3"]});
        assert_eq!(
            run("launch", dolby.clone()).unwrap()["host_output"]["audio_channels"],
            6
        );
        let caps = run("stream", dolby).unwrap()["capabilities"].clone();
        assert_eq!(caps["audio_passthrough"], json!(["ac3", "eac3"]));
        assert!(caps.get("audio_channels").is_none());
        for bad in [
            json!({"audio_channels": 4}),
            json!({"audio_passthrough": ["opus"]}),
            json!({"audio_passthrough": ["ac3", "eac3", "ac3"]}),
        ] {
            assert!(run("stream", bad).is_err());
        }
    }
    #[test]
    fn chroma_444_is_listed_only_for_offered_codecs_whose_decoder_reports_it() {
        let without = run(
            "stream",
            json!({"codecs": ["h264", "hevc"], "media_encryption": "off"}),
        )
        .unwrap();
        assert!(
            without["capabilities"]
                .get("receiver_capabilities")
                .is_none()
        );
        let with = run(
            "stream",
            json!({"codecs": ["h264", "hevc"], "chroma_444": ["hevc", "av1"],
                "media_encryption": "off"}),
        )
        .unwrap();
        assert_eq!(
            with["capabilities"]["receiver_capabilities"],
            json!(["chroma-444-hevc"])
        );
    }

    #[test]
    fn the_screen_is_listed_larger_side_first_beside_resolution_follow() {
        let listed = |screen: Value| {
            run(
                "stream",
                json!({"screen": screen, "media_encryption": "off"}),
            )
            .unwrap()["capabilities"]["receiver_capabilities"]
                .clone()
        };
        assert_eq!(
            listed(json!([1080, 2400])),
            json!(["resolution-follow-v1", "screen-2400x1080"])
        );
        assert_eq!(
            listed(json!([3840, 2160])),
            json!(["resolution-follow-v1", "screen-3840x2160"])
        );
        // No screen, or a nonsense one, lists neither.
        assert_eq!(listed(json!(null)), Value::Null);
        assert_eq!(listed(json!([0, 1080])), Value::Null);
    }

    #[test]
    fn media_encryption_lists_sealed_media_unless_off() {
        let listed = |setting: Value| {
            run("stream", json!({"media_encryption": setting})).unwrap()["capabilities"]
                ["receiver_capabilities"]
                .clone()
        };
        assert_eq!(listed(json!("off")), Value::Null);
        assert_eq!(listed(json!(null))[0], mss_transport::MEDIA_AEAD_CAPABILITY);
        assert_eq!(
            listed(json!("auto"))[0],
            mss_transport::MEDIA_AEAD_CAPABILITY
        );
        assert_eq!(listed(json!("on"))[1], mss_transport::MEDIA_AEAD_ON);
    }

    #[test]
    fn packet_size_is_listed_only_off_standard() {
        let listed = |packet: Value| {
            run(
                "stream",
                json!({"packet_size": packet, "media_encryption": "off"}),
            )
            .unwrap()["capabilities"]["receiver_capabilities"]
                .clone()
        };
        assert_eq!(listed(json!(null)), Value::Null);
        assert_eq!(listed(json!("standard")), Value::Null);
        assert_eq!(listed(json!("auto")), json!(["max-packet-1392"]));
        assert_eq!(listed(json!("1000")), json!(["max-packet-1000"]));
    }

    #[test]
    fn the_maximum_bitrate_is_listed_only_when_one_is_chosen() {
        let listed = |max: Value| {
            run(
                "stream",
                json!({"max_bitrate_mbps": max, "media_encryption": "off"}),
            )
            .unwrap()["capabilities"]["receiver_capabilities"]
                .clone()
        };
        // Automatic sends nothing, so the request is today's.
        assert_eq!(listed(json!(null)), Value::Null);
        assert_eq!(listed(json!(50)), json!(["max-mbps-50"]));
        assert_eq!(listed(json!(0)), Value::Null);
        assert_eq!(listed(json!(400)), Value::Null);
    }

    #[test]
    fn tv_smooth_choices_reach_the_stream_capabilities() {
        let stream = run("stream", json!({})).unwrap();
        let caps = &stream["capabilities"];
        assert_eq!(caps["video_transport"], "udp");
        assert_eq!(caps["fec"], true);
        assert_eq!(caps["keyframe_requests"], true);
        assert_eq!(caps["recovery_codecs"], json!(["h264", "hevc", "av1"]));
        assert_eq!(caps["frame_cap"], "single");
        assert_eq!(caps["pacing"], true);
        assert_eq!(stream["early_loss"], true);

        let stream = run(
            "stream",
            json!({"video_transport": "quic", "fec": false,
            "loss_recovery": "wait", "late_window_ms": 20, "early_loss": false, "frame_cap": "off", "pacing": false}),
        )
        .unwrap();
        let caps = &stream["capabilities"];
        assert_eq!(caps["video_transport"], "quic");
        assert_eq!(caps["fec"], false);
        assert_eq!(caps["keyframe_requests"], false);
        assert!(caps.get("recovery_codecs").is_none());
        // Invalidate asks for recovery like Request; the bridge decides what it sends.
        let invalidate = run(
            "stream",
            json!({"loss_recovery": "invalidate", "media_encryption": "off"}),
        )
        .unwrap();
        assert_eq!(invalidate["loss_recovery"], "invalidate");
        assert_eq!(invalidate["capabilities"]["keyframe_requests"], true);
        assert_eq!(
            invalidate["capabilities"]["recovery_codecs"],
            json!(["h264", "hevc", "av1"])
        );
        let refresh = run(
            "stream",
            json!({"loss_recovery": "intra_refresh", "media_encryption": "off"}),
        )
        .unwrap();
        assert_eq!(refresh["loss_recovery"], "intra_refresh");
        assert_eq!(refresh["capabilities"]["keyframe_requests"], true);
        assert_eq!(
            refresh["capabilities"]["receiver_capabilities"],
            json!(["intra-refresh-v1"])
        );
        assert!(
            invalidate["capabilities"]
                .get("receiver_capabilities")
                .is_none()
        );
        assert_eq!(caps["frame_cap"], "off");
        assert_eq!(caps["pacing"], false);
        assert_eq!(stream["late_window_ms"], 20);
        assert_eq!(stream["early_loss"], false);
    }

    #[test]
    fn reed_solomon_is_asked_for_unless_fec_is_off_or_the_scheme_is_xor() {
        for (extra, wanted) in [
            (json!({}), true),
            (json!({"fec_scheme": "auto"}), true),
            (json!({"fec_scheme": "xor"}), false),
            (json!({"fec": false}), false),
        ] {
            let caps = run("stream", extra.clone()).unwrap()["capabilities"].clone();
            assert_eq!(
                caps.get("fec_rs"),
                wanted.then_some(&json!(true)),
                "{extra}"
            );
        }
    }

    #[test]
    fn audio_fec_is_asked_for_even_with_fec_off_unless_switched_off() {
        for (extra, wanted) in [
            (json!({}), true),
            (json!({"fec": false}), true),
            (json!({"audio_fec": false}), false),
        ] {
            let caps = run("stream", extra.clone()).unwrap()["capabilities"].clone();
            assert_eq!(caps["audio_fec"], wanted, "{extra}");
        }
    }

    #[test]
    fn audio_off_and_ten_ms_audio_are_asked_only_when_chosen() {
        let caps =
            run("stream", json!({"audio": true, "audio_frame_ms": 5})).unwrap()["capabilities"]
                .clone();
        assert!(caps.get("audio").is_none() && caps.get("audio_frame_ms").is_none());
        let caps =
            run("stream", json!({"audio": false, "audio_frame_ms": 10})).unwrap()["capabilities"]
                .clone();
        assert_eq!(
            (caps["audio"].clone(), caps["audio_frame_ms"].clone()),
            (json!(false), json!(10))
        );
        assert!(run("stream", json!({"audio_frame_ms": 20})).is_err());
    }

    #[test]
    fn the_wanted_audio_codec_and_fec_reach_the_stream_capabilities() {
        let caps = run("stream", json!({"fec": null})).unwrap()["capabilities"].clone();
        assert!(caps["audio_codec"].is_null() && caps["fec"].is_null());
        let caps =
            run("stream", json!({"audio_codec": "raw_pcm", "fec": true})).unwrap()["capabilities"]
                .clone();
        assert_eq!(caps["audio_codec"], "raw_pcm");
        assert_eq!(caps["fec"], true);
        let host: Value = serde_json::to_value(
            serde_json::from_value::<mss_audio::AudioCodec>(caps["audio_codec"].clone()).unwrap(),
        )
        .unwrap();
        assert_eq!(host, "raw_pcm");
        assert!(run("stream", json!({"audio_codec": "flac"})).is_err());
    }

    #[test]
    fn a_fractional_screen_rate_reaches_the_stream_capabilities_and_older_hosts_lose_it() {
        let caps = run("stream", json!({})).unwrap()["capabilities"].clone();
        assert!(caps.get("fps_millis").is_none());
        let mut action = run(
            "stream",
            json!({"supported": [[1920, 1080, 60]], "fps_millis": 59940}),
        )
        .unwrap();
        assert_eq!(action["capabilities"]["fps_millis"], 59940);
        assert_eq!(action["capabilities"]["max_fps"], 60);
        mss_transport::omit_fractional_fps_field(&mut action);
        assert!(action["capabilities"].get("fps_millis").is_none());
        // Not the chosen rate (60 here), so it is dropped.
        let caps = run(
            "stream",
            json!({"supported": [[1920, 1080, 60]], "fps_millis": 29970}),
        )
        .unwrap()["capabilities"]
            .clone();
        assert!(caps.get("fps_millis").is_none());
    }

    #[test]
    fn follow_the_game_launches_at_the_full_screen_and_says_so() {
        let follow = json!({"supported": [[3840, 2160, 60], [1920, 1080, 60]], "current": [1920, 1080],
            "screen": [3840, 2160], "follow_game": true});
        let target = run("launch", follow).unwrap()["stream_target"].clone();
        assert_eq!([&target["width"], &target["height"]], [3840, 2160]);
        assert_eq!(target["follow_game"], true);
        let fixed = run(
            "launch",
            json!({"current": [1920, 1080], "screen": [3840, 2160],
            "supported": [[3840, 2160, 60], [1920, 1080, 60]]}),
        )
        .unwrap();
        assert_eq!(fixed["stream_target"]["width"], 1920);
        assert!(fixed["stream_target"].get("follow_game").is_none());
        assert_eq!(fixed["stream_target"]["screen"], json!([3840, 2160]));
    }

    #[test]
    fn caps_bound_the_chosen_size_and_rate() {
        let action = run(
            "launch",
            json!({"supported": [[3840, 2160, 120], [1920, 1080, 120]], "current": [3840, 2160],
                "max_height": 1080, "max_fps": 60}),
        )
        .unwrap();
        let target = &action["stream_target"];
        assert_eq!(
            [&target["width"], &target["height"], &target["fps"]],
            [1920, 1080, 60]
        );
        // A cap below every mode leaves nothing to play.
        assert!(run("launch", json!({"max_height": 480})).is_err());
    }

    #[test]
    fn a_manual_bitrate_turns_adaptive_off_and_is_bounded() {
        let stream = run("stream", json!({"bitrate_kbps": 50000})).unwrap();
        assert_eq!(stream["capabilities"]["bitrate_kbps"], 50000);
        assert_eq!(stream["capabilities"]["adaptive_bitrate"], false);
        for bad in [
            json!({"bitrate_kbps": 999}),
            json!({"bitrate_kbps": 360001}),
            json!({"bitrate_kbps": 5000, "adaptive_bitrate": true}),
        ] {
            assert!(run("stream", bad).is_err());
        }
    }

    #[test]
    fn unknown_or_inconsistent_values_are_rejected() {
        for bad in [
            json!({"codecs": ["vp9"]}),
            json!({"codecs": []}),
            json!({"codecs": ["h264", "h264"]}),
            json!({"hdr_codecs": ["h264"], "hdr": true}),
            json!({"preferred_codec": "hevc"}),
            json!({"preferred_codec": "auto"}),
            json!({"late_window_ms": 201}),
            json!({"loss_recovery": "auto"}),
            json!({"max_fps": 10}),
            json!({"max_height": 9000}),
            json!({"colour": "blue"}),
        ] {
            assert!(run("stream", bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn clocked_video_must_match_its_codec_and_legacy_video_is_h264_only() {
        let reply = |codec: &str, container: &str| json!({"video": {"codec": codec, "container": container}});
        assert!(check_video(&reply("h264", "annex_b"), true).is_ok());
        assert!(check_video(&reply("hevc", "annex_b"), true).is_ok());
        assert!(check_video(&reply("av1", "obu"), true).is_ok());
        assert!(check_video(&reply("av1", "annex_b"), true).is_err());
        assert!(check_video(&reply("hevc", "mpeg_ts"), true).is_err());
        assert!(check_video(&reply("vp9", "annex_b"), true).is_err());
        assert!(check_video(&reply("h264", "mpeg_ts"), false).is_ok());
        assert!(check_video(&json!({}), false).is_ok());
        assert!(check_video(&reply("hevc", "mpeg_ts"), false).is_err());
    }
}
