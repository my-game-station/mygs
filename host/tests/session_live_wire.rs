use mygs_host::{Action, Reply, StreamFormat};
use serde_json::json;

#[test]
fn session_live_actions_and_format_use_the_pinned_json() {
    let apply_json = json!({
        "type": "session.settings.apply", "values": {"display.fps": 30}
    });
    let apply: Action = serde_json::from_value(apply_json.clone()).unwrap();
    assert!(matches!(&apply, Action::SessionSettingsApply { values }
        if *values == serde_json::Map::from_iter([("display.fps".into(), json!(30))])));
    assert_eq!(serde_json::to_value(apply).unwrap(), apply_json);
    assert_eq!(
        serde_json::to_value(Action::SessionEvents {}).unwrap(),
        json!({"type":"session_events"})
    );
    assert!(serde_json::from_value::<Action>(json!({"type":"session_events","extra":1})).is_err());

    let event = json!({"type":"stream.format","epoch":4,"width":2560,"height":1440,"fps":30});
    assert_eq!(
        serde_json::to_value(StreamFormat {
            epoch: 4,
            width: 2560,
            height: 1440,
            fps: 30,
            codec: None,
            hdr: None,
        })
        .unwrap(),
        event
    );
    // A live-format-v1 receiver also reads the codec and HDR; older ones never get them.
    let rebuilt = json!({"type":"stream.format","epoch":5,"width":2560,"height":1440,"fps":30,
        "codec":"hevc","hdr":false});
    let format = StreamFormat {
        epoch: 5,
        width: 2560,
        height: 1440,
        fps: 30,
        codec: Some(mss_media::VideoCodec::Hevc),
        hdr: Some(false),
    };
    assert_eq!(serde_json::to_value(format).unwrap(), rebuilt);
    let format: StreamFormat = serde_json::from_value(rebuilt).unwrap();
    assert_eq!(format.codec, Some(mss_media::VideoCodec::Hevc));
    assert_eq!(
        serde_json::to_value(Action::SessionDecoderFailed {}).unwrap(),
        json!({"type":"session.decoder_failed"})
    );
    let format: StreamFormat = serde_json::from_value(event).unwrap();
    assert_eq!(
        (format.epoch, format.width, format.height, format.fps),
        (4, 2560, 1440, 30)
    );

    let old_reply = json!({"ok":true,"message":"ok","games":[],"running":null,"session_id":null});
    let mut reply: Reply = serde_json::from_value(old_reply.clone()).unwrap();
    assert!(reply.settings.is_none());
    assert_eq!(serde_json::to_value(&reply).unwrap(), old_reply);
    let settings = json!({"applied":{"display.fps":30},"values":{},"refused":{}});
    reply.settings = Some(settings.clone());
    let wire = serde_json::to_value(&reply).unwrap();
    assert_eq!(wire["settings"], settings);
    assert_eq!(
        serde_json::from_value::<Reply>(wire).unwrap().settings,
        Some(settings)
    );
}
