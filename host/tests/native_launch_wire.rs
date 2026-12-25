use mss_transport::encode_control;
use mygs_host::{Action, Request, StreamGrant};
use myinput::DualSenseHidOffer;

// Synthetic data only: no device access, virtual device, or launched process.
fn controller() -> DualSenseHidOffer {
    myinput::virtual_dualsense::synthetic_offer("ab".repeat(32), [2, 3, 4, 5, 6, 7])
}

#[test]
fn native_launch_request_round_trip_preserves_controller_reports_and_identity() {
    let offer = controller();
    let identity = offer.identity_fingerprint().unwrap();
    let direct: DualSenseHidOffer =
        serde_json::from_slice(&encode_control(&offer).unwrap()).unwrap();
    assert_eq!(direct.features, offer.features);
    let request = Request {
        version: 1,
        credential: StreamGrant {
            device: "synthetic-client".into(),
            token: "cd".repeat(32),
        },
        action: Action::Launch {
            take_over: false,
            take_over_from: None,
            preparation_progress: false,
            preparation_stages: false,
            game_ready_progress: false,
            update_progress: false,
            host_output: None,
            stream_target: None,
            game: "synthetic-game".into(),
            controller: Some(offer.clone()),
            capture: Default::default(),
            launch_action: None,
            controllers: vec![],
        },
    };
    let wire = encode_control(&request).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&wire).unwrap();
    assert_eq!(json["action"]["type"], "launch");
    assert!(
        json["action"].get("preparation_progress").is_none(),
        "legacy launch encoding is unchanged without opt-in"
    );
    assert_eq!(
        json["action"]["controller"]["features"],
        serde_json::json!({"5": offer.features[&5], "9": offer.features[&9], "32": offer.features[&32]})
    );
    let decoded: Request = serde_json::from_slice(&wire).expect("native Launch must decode");
    assert_eq!(decoded.version, 1);
    assert_eq!(decoded.credential.device, "synthetic-client");
    assert_eq!(decoded.credential.token, "cd".repeat(32));
    let Action::Launch {
        game,
        controller: Some(decoded_offer),
        ..
    } = &decoded.action
    else {
        panic!("native Launch controller lost");
    };
    assert_eq!(game, "synthetic-game");
    assert_eq!(decoded_offer.session_id, offer.session_id);
    assert_eq!(decoded_offer.descriptor, offer.descriptor);
    assert_eq!(decoded_offer.features, offer.features);
    assert_eq!(decoded_offer.identity_fingerprint().unwrap(), identity);
    assert_eq!(encode_control(&decoded).unwrap(), wire);
}

#[test]
fn native_launch_request_rejects_ambiguous_or_unbounded_features() {
    let mut offer = controller();
    offer.features.clear();
    let offer = serde_json::to_string(&offer).unwrap();
    for features in [
        r#"{"5":[5],"5":[5]}"#.to_owned(),
        r#"{"5":[5],"05":[5]}"#.to_owned(),
        r#"{"+5":[5]}"#.to_owned(),
        r#"{"256":[5]}"#.to_owned(),
        r#"{"0":[0]}"#.to_owned(),
        r#"{"invalid":[5]}"#.to_owned(),
        r#"{"5":["5"]}"#.to_owned(),
        r#"{"5":[256]}"#.to_owned(),
        r#"{"5":[5],"9":[9],"32":[32],"33":[33]}"#.to_owned(),
        format!(
            r#"{{"5":{}}}"#,
            serde_json::to_string(&vec![5; 65]).unwrap()
        ),
    ] {
        let controller = offer.replace("\"features\":{}", &format!("\"features\":{features}"));
        let wire = format!(
            r#"{{"version":1,"credential":{{"device":"synthetic-client","token":"synthetic-token"}},"action":{{"type":"launch","game":"synthetic-game","controller":{controller}}}}}"#
        );
        assert!(
            serde_json::from_slice::<Request>(wire.as_bytes()).is_err(),
            "accepted invalid native Launch features {features}"
        );
    }
}

#[test]
fn native_launch_decode_keeps_physical_feature_validation_required() {
    let mut offer = controller();
    offer.features.get_mut(&9).unwrap()[0] = 5;
    let wire = encode_control(&Request {
        version: 1,
        credential: StreamGrant {
            device: "synthetic-client".into(),
            token: "cd".repeat(32),
        },
        action: Action::Launch {
            take_over: false,
            take_over_from: None,
            preparation_progress: false,
            preparation_stages: false,
            game_ready_progress: false,
            update_progress: false,
            host_output: None,
            stream_target: None,
            game: "synthetic-game".into(),
            controller: Some(offer),
            capture: Default::default(),
            launch_action: None,
            controllers: vec![],
        },
    })
    .unwrap();
    let decoded: Request = serde_json::from_slice(&wire).unwrap();
    let Action::Launch {
        controller: Some(offer),
        ..
    } = decoded.action
    else {
        panic!("native Launch controller lost");
    };
    assert_eq!(offer.features[&9][0], 5);
    assert!(offer.validate().is_err());
    assert!(offer.identity_fingerprint().is_err());
}

#[test]
fn launch_without_controllers_still_parses() {
    let wire = br#"{"version":1,"credential":{"device":"d","token":"t"},"action":{"type":"launch","game":"g","controller":null}}"#;
    let request: Request = serde_json::from_slice(wire).unwrap();
    let Action::Launch { controllers, .. } = request.action else {
        panic!("not a launch");
    };
    assert!(controllers.is_empty());
}

/// A paired device answers a launch's Cloud question by launching again with the chosen id.
#[test]
fn a_cloud_answer_travels_with_the_launch() {
    let wire = br#"{"version":1,"credential":{"device":"d","token":"t"},"action":{"type":"launch","game":"g","controller":null,"launch_action":"cloud-use-local"}}"#;
    let request: Request = serde_json::from_slice(wire).unwrap();
    let Action::Launch { launch_action, .. } = &request.action else {
        panic!("not a launch");
    };
    assert_eq!(launch_action.as_deref(), Some("cloud-use-local"));
    assert!(mygs_host::launch_resolver::recovery_action(
        "cloud-use-local"
    ));
}

#[test]
fn old_clients_still_send_their_controller_identity() {
    // The host no longer compares it, but a 0.4.1 client still sends it.
    let id = "ab".repeat(32);
    let resume = format!(
        r#"{{"version":1,"credential":{{"device":"d","token":"t"}},"action":{{"type":"resume","controller_identity":"{id}"}}}}"#
    );
    let request: Request = serde_json::from_str(&resume).unwrap();
    assert!(matches!(request.action, Action::Resume { controller_identity: Some(i) } if i == id));
    let arrivals = r#"{"version":1,"credential":{"device":"d","token":"t"},"action":{"type":"controllers","arrivals":[]}}"#;
    let request: Request = serde_json::from_str(arrivals).unwrap();
    assert!(matches!(request.action, Action::Controllers { arrivals } if arrivals.is_empty()));
}

#[test]
fn attach_controllers_request_names_the_game_instance_and_its_arrivals() {
    let arrival = r#"{"slot":1,"generation":2,"type":"xbox","identity":"IDENT","capabilities":{"motion":false,"touchpad":false,"rumble":true,"trigger_rumble":true,"lights":false,"battery":true,"paddles":0}}"#
        .replace("IDENT", &"a".repeat(64));
    let wire = format!(
        r#"{{"version":1,"credential":{{"device":"d","token":"t"}},"action":{{"type":"attach_controllers","session_id":"s1","arrivals":[{arrival}]}}}}"#
    );
    let request: Request = serde_json::from_str(&wire).unwrap();
    let Action::AttachControllers {
        session_id,
        arrivals,
        ..
    } = &request.action
    else {
        panic!("not an attach");
    };
    assert_eq!(session_id, "s1");
    assert_eq!((arrivals[0].slot, arrivals[0].generation), (1, 2));
    let json: serde_json::Value =
        serde_json::from_slice(&encode_control(&request).unwrap()).unwrap();
    assert_eq!(json["action"]["type"], "attach_controllers");
    // Arrivals may be announced later; the session id may not be left out.
    let bare = r#"{"version":1,"credential":{"device":"d","token":"t"},"action":{"type":"attach_controllers","session_id":"s1"}}"#;
    assert!(matches!(
        serde_json::from_str::<Request>(bare).unwrap().action,
        Action::AttachControllers { arrivals, .. } if arrivals.is_empty()
    ));
    for bad in [
        r#"{"version":1,"credential":{"device":"d","token":"t"},"action":{"type":"attach_controllers"}}"#,
        r#"{"version":1,"credential":{"device":"d","token":"t"},"action":{"type":"attach_controllers","session_id":"s1","screen":true}}"#,
    ] {
        assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
    }
}

#[test]
fn attach_reply_carries_epoch_seats_and_refusals_and_old_replies_still_decode() {
    use mygs_host::controller_attachments::{ArrivalRefusal, AttachReply, Refusal, supported};
    use myinput::EmulatorKind;
    let reply: AttachReply = serde_json::from_str(
        r#"{"ok":true,"epoch":3,"admitted":[[0,"xbox"],[1,"dualsense"]],"raw":1,"refused":[[2,"invalid"]]}"#,
    )
    .unwrap();
    assert_eq!(reply.epoch, Some(3));
    assert_eq!(
        reply.admitted,
        vec![(0, EmulatorKind::Xbox), (1, EmulatorKind::Dualsense)]
    );
    assert_eq!(
        (reply.raw, reply.refused),
        (Some(1), vec![(2, ArrivalRefusal::Invalid)])
    );
    let refused = serde_json::to_value(AttachReply::refused(Refusal::StaleSession)).unwrap();
    assert_eq!(
        refused,
        serde_json::json!({"ok":false,"reason":"stale_session"})
    );
    // A Launch or Resume reply from a host before attachments still decodes.
    let old = r#"{"ok":true,"message":"ok","games":[],"running":"g","session_id":"s1","emulators":[[0,"xbox"]]}"#;
    let reply: mygs_host::Reply = serde_json::from_str(old).unwrap();
    assert!(!supported(reply.server_capabilities.as_deref()));
    assert_eq!(reply.session_id.as_deref(), Some("s1"));
}
