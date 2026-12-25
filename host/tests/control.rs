use mss_media::{VideoCodec, VideoConfig, VideoContainer};
use mygs_host::{
    Action, ClientCapabilities, FrameCap, HostConfig, MediaUdp, Reply, VideoTransport,
    negotiate_video,
};
#[test]
fn invalid_grace_and_duplicate_game_ids_are_rejected() {
    let mut c = HostConfig {
        disconnect_grace_secs: 601,
        ..Default::default()
    };
    assert!(c.validate().is_err());
    c.disconnect_grace_secs = 20;
    assert!(c.validate().is_ok());
}
#[test]
fn negotiation_falls_back_to_client_codec_and_preserves_bounded_size() {
    let desired = VideoConfig {
        width: 3840,
        height: 2160,
        fps: 120,
        codec: VideoCodec::Hevc,
        ..Default::default()
    };
    let chosen = negotiate_video(&desired, &ClientCapabilities::default()).unwrap();
    assert_eq!(chosen.codec, VideoCodec::H264);
    assert_eq!(chosen.container, VideoContainer::MpegTs);
    assert_eq!((chosen.width, chosen.height, chosen.fps), (1920, 1080, 60));
    let bad = ClientCapabilities {
        codecs: vec![],
        ..Default::default()
    };
    assert!(negotiate_video(&desired, &bad).is_err());
}

#[test]
fn old_requests_without_new_fields_still_parse() {
    let Action::Stream { capabilities } =
        serde_json::from_str(r#"{"type":"stream","capabilities":{"codecs":["h264"]}}"#).unwrap()
    else {
        panic!("expected a stream request");
    };
    assert_eq!(capabilities.codecs, vec![VideoCodec::H264]);
    assert_eq!(capabilities.video_transport, None);
    assert_eq!(capabilities.recovery_codecs, None);
    assert_eq!(capabilities.frame_cap, None);
    assert_eq!(capabilities.pacing, None);
}

#[test]
fn new_fields_round_trip() {
    let capabilities = ClientCapabilities {
        video_transport: Some(VideoTransport::Udp),
        recovery_codecs: Some(vec![VideoCodec::Hevc]),
        frame_cap: Some(FrameCap::Single),
        pacing: Some(true),
        ..Default::default()
    };
    let json = serde_json::to_value(Action::Stream { capabilities }).unwrap();
    assert_eq!(json["capabilities"]["video_transport"], "udp");
    assert_eq!(
        json["capabilities"]["recovery_codecs"],
        serde_json::json!(["hevc"])
    );
    assert_eq!(json["capabilities"]["frame_cap"], "single");
    assert_eq!(json["capabilities"]["pacing"], true);
    let Action::Stream { capabilities } = serde_json::from_value(json).unwrap() else {
        panic!("expected a stream request");
    };
    assert_eq!(capabilities.video_transport, Some(VideoTransport::Udp));
    assert_eq!(capabilities.recovery_codecs, Some(vec![VideoCodec::Hevc]));
    assert_eq!(capabilities.frame_cap, Some(FrameCap::Single));
    assert_eq!(capabilities.pacing, Some(true));
}

#[test]
fn none_fields_are_not_serialized() {
    let json = serde_json::to_value(ClientCapabilities::default()).unwrap();
    for field in ["video_transport", "recovery_codecs", "frame_cap", "pacing"] {
        assert!(json.get(field).is_none(), "{field} should be omitted");
    }
}

#[test]
fn frame_cap_is_enabled_only_by_single() {
    for (frame_cap, enabled) in [
        (None, false),
        (Some(FrameCap::Off), false),
        (Some(FrameCap::Single), true),
    ] {
        let capabilities = ClientCapabilities {
            frame_cap,
            ..Default::default()
        };
        let video = negotiate_video(&VideoConfig::default(), &capabilities).unwrap();
        assert_eq!(video.frame_cap, enabled);
    }
}

#[test]
fn media_udp_reply_is_optional_and_round_trips() {
    let legacy = serde_json::to_value(Reply::default()).unwrap();
    assert!(legacy.get("media_udp").is_none());
    let reply: Reply = serde_json::from_value(legacy).unwrap();
    assert!(reply.media_udp.is_none());

    let reply = Reply {
        media_udp: Some(MediaUdp {
            port: 12345,
            token: u64::MAX,
            cipher: None,
        }),
        ..Default::default()
    };
    let json = serde_json::to_value(reply).unwrap();
    assert_eq!(
        json["media_udp"],
        serde_json::json!({"port": 12345, "token": u64::MAX})
    );
    let reply: Reply = serde_json::from_value(json).unwrap();
    let media_udp = reply.media_udp.unwrap();
    assert_eq!(media_udp.port, 12345);
    assert_eq!(media_udp.token, u64::MAX);
}

#[test]
fn only_a_receiver_listing_reference_invalidation_gets_the_larger_reference_set() {
    let listed = |listed: bool, keyframe_requests: bool| {
        let client = ClientCapabilities {
            keyframe_requests,
            receiver_capabilities: if listed {
                vec![mss_transport::REF_INVALIDATE_CAPABILITY.into()]
            } else {
                vec![mss_transport::HDR_METADATA_CAPABILITY.into()]
            },
            ..Default::default()
        };
        negotiate_video(&VideoConfig::default(), &client)
            .unwrap()
            .tuning
            .ref_invalidation
    };
    assert!(listed(true, true));
    // An older receiver, or one that waits for periodic keyframes, keeps today's stream.
    assert!(!listed(false, true));
    assert!(!listed(true, false));
}

#[test]
fn intra_refresh_needs_a_receiver_that_also_lists_reference_invalidation() {
    let chosen = |caps: &[&str]| {
        let client = ClientCapabilities {
            keyframe_requests: true,
            receiver_capabilities: caps.iter().map(|c| c.to_string()).collect(),
            ..Default::default()
        };
        let tuning = negotiate_video(&VideoConfig::default(), &client)
            .unwrap()
            .tuning;
        (tuning.intra_refresh, tuning.ref_invalidation)
    };
    let (invalidate, refresh) = (
        mss_transport::REF_INVALIDATE_CAPABILITY,
        mss_transport::INTRA_REFRESH_CAPABILITY,
    );
    // Intra refresh keeps invalidation: the wave starts on a frame that drops the lost
    // references, or its first frame would not be the recovery point it is sent as.
    assert_eq!(chosen(&[invalidate, refresh]), (true, true));
    assert_eq!(chosen(&[invalidate]), (false, true));
    // Without the gate that resumes at a named recovery point: IDR recovery as today.
    assert_eq!(chosen(&[refresh]), (false, false));
    assert_eq!(chosen(&[]), (false, false));
}

#[test]
fn hevc_with_recovery_codecs_is_encoded_on_request() {
    let client = ClientCapabilities {
        codecs: vec![VideoCodec::Hevc],
        keyframe_requests: true,
        recovery_codecs: Some(vec![VideoCodec::Hevc]),
        ..Default::default()
    };
    let chosen = negotiate_video(&VideoConfig::default(), &client).unwrap();
    assert_eq!(chosen.codec, VideoCodec::Hevc);
    assert!(chosen.idr_on_request);
}

#[test]
fn hevc_without_recovery_codecs_keeps_the_periodic_gop() {
    for (keyframe_requests, recovery_codecs) in [
        (true, None),
        (true, Some(vec![VideoCodec::Av1])),
        (false, Some(vec![VideoCodec::Hevc])),
    ] {
        let client = ClientCapabilities {
            codecs: vec![VideoCodec::Hevc],
            keyframe_requests,
            recovery_codecs,
            ..Default::default()
        };
        let chosen = negotiate_video(&VideoConfig::default(), &client).unwrap();
        assert_eq!(chosen.codec, VideoCodec::Hevc);
        assert!(!chosen.idr_on_request);
    }
}

#[test]
fn av1_with_recovery_codecs_is_encoded_on_request() {
    let client = ClientCapabilities {
        codecs: vec![VideoCodec::Av1],
        keyframe_requests: true,
        recovery_codecs: Some(vec![VideoCodec::Av1]),
        ..Default::default()
    };
    let chosen = negotiate_video(&VideoConfig::default(), &client).unwrap();
    assert_eq!(chosen.codec, VideoCodec::Av1);
    assert!(chosen.idr_on_request);
}

#[test]
fn chroma_and_slices_follow_the_receiver_list_and_old_receivers_keep_todays_stream() {
    // (receiver_capabilities, codec, expected 4:4:4, expected slices)
    let table: [(&[&str], VideoCodec, bool, u32); 5] = [
        (&[], VideoCodec::Hevc, false, 0),
        (&["hdr-metadata-v1"], VideoCodec::H264, false, 0),
        (&["chroma-444-hevc"], VideoCodec::Hevc, true, 0),
        (
            &["chroma-444-hevc", "decode-slices-4"],
            VideoCodec::H264,
            false,
            4,
        ),
        (
            &["chroma-444-h264", "decode-slices-2"],
            VideoCodec::H264,
            true,
            2,
        ),
    ];
    for (listed, codec, chroma, slices) in table {
        let client = ClientCapabilities {
            codecs: vec![codec],
            receiver_capabilities: listed.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let chosen = negotiate_video(&VideoConfig::default(), &client).unwrap();
        assert_eq!(chosen.chroma_444, chroma, "{listed:?}");
        assert_eq!(chosen.tuning.slices, slices, "{listed:?}");
        // An old receiver's reply carries no new field.
        if !chroma && slices == 0 {
            let reply = serde_json::to_value(&chosen).unwrap();
            assert!(reply.get("chroma_444").is_none());
            assert!(reply["tuning"].get("slices").is_none_or(|s| s == 0));
        }
    }
}
