use super::*;

const SESSION: &str = "instance-1";
fn pad(buttons: u32) -> Value {
    json!({"slot":0,"generation":1,"state":{"buttons":buttons,"left_stick":[0.5,0.0],"right_stick":[0.0,0.0],
        "triggers":[0.0,0.0],"dpad":[0,0],"gyro":null,"acceleration":null,"touchpad":[]}})
}
fn frames(packets: Vec<Bytes>) -> Vec<MediaFrame> {
    let mut assembly = Reassembler::default();
    packets
        .iter()
        .filter_map(|p| assembly.push(p, Instant::now()).unwrap())
        .collect()
}
fn envelope(frame: &MediaFrame) -> Value {
    serde_json::from_slice(&frame.payload).unwrap()
}

#[test]
fn input_uses_the_epoch() {
    let mut attach = Attachment::new(SESSION, 42, 1500);
    let now = Instant::now();
    for sequence in 1..=2u64 {
        let sent = frames(attach.input(&json!({"controllers":[pad(1)]}), now).unwrap());
        assert_eq!(sent.len(), 1);
        assert_eq!(
            (sent[0].kind, sent[0].epoch, sent[0].frame_id),
            (MediaKind::Input, 42, sequence)
        );
        let input = envelope(&sent[0]);
        assert_eq!(input["session_id"], SESSION);
        assert_eq!(input["sequence"], sequence);
        assert_eq!(input["state"]["controllers"][0], pad(1));
        assert_eq!(input["state"]["keyboard_keys"], json!([]));
        assert_eq!(input["state"]["controller"], released_pad());
    }
}

#[test]
fn keepalive_resends_last_state() {
    let mut attach = Attachment::new(SESSION, 42, 1200);
    let start = Instant::now();
    assert!(
        attach.keepalive(start + KEEPALIVE).is_empty(),
        "nothing to renew yet"
    );
    attach
        .input(&json!({"controllers":[pad(2)]}), start)
        .unwrap();
    assert!(attach.keepalive(start + KEEPALIVE / 2).is_empty());
    let again = frames(attach.keepalive(start + KEEPALIVE));
    assert_eq!(again[0].frame_id, 2, "a renewal is a new sequence");
    assert_eq!(envelope(&again[0])["state"]["controllers"][0], pad(2));
    assert!(
        attach
            .keepalive(start + KEEPALIVE + KEEPALIVE / 2)
            .is_empty()
    );
    assert_eq!(
        frames(attach.keepalive(start + KEEPALIVE * 2))[0].frame_id,
        3
    );
}

#[test]
fn one_request_at_a_time() {
    let mut attach = Attachment::new(SESSION, 42, 1200);
    let arrive = attach
        .command(&json!({"type":"arrive","arrivals":[{"slot":0}]}))
        .unwrap()
        .expect("sent at once");
    assert_eq!(arrive["type"], "attach_controllers");
    assert_eq!(arrive["session_id"], SESSION);
    assert_eq!(arrive["arrivals"], json!([{"slot":0}]));
    assert!(
        attach
            .command(&json!({"type":"depart","departures":[[0,1]]}))
            .unwrap()
            .is_none(),
        "waits for the arrival's reply"
    );
    let replied = attach.reply(Ok(json!({"ok":true,"admitted":[[0,"dualsense"]]})));
    assert_eq!(replied.event["event"], "reply");
    assert_eq!(replied.event["command"], "arrive");
    assert_eq!(replied.event["admitted"], json!([[0, "dualsense"]]));
    assert!(replied.fatal.is_none());
    let depart = replied.next.expect("the departure follows");
    assert_eq!(
        depart,
        json!({"type":"depart_controllers","departures":[[0,1]]})
    );
    let replied = attach.reply(Err("control request timed out".into()));
    assert_eq!(
        (
            replied.event["command"].as_str(),
            replied.event["ok"].as_bool()
        ),
        (Some("depart"), Some(false))
    );
    assert!(replied.next.is_none() && replied.fatal.is_none());
    assert!(attach.command(&json!({"type":"close"})).is_err());
}

#[test]
fn a_refused_attachment_is_fatal() {
    let mut attach = Attachment::new(SESSION, 42, 1200);
    attach
        .command(&json!({"type":"arrive","arrivals":[]}))
        .unwrap();
    attach
        .command(&json!({"type":"arrive","arrivals":[]}))
        .unwrap();
    let replied = attach.reply(Ok(json!({"ok":false,"reason":"no_game"})));
    assert_eq!(replied.fatal.as_deref(), Some("no_game"));
    assert!(replied.next.is_none());
}

#[test]
fn a_refused_departure_lets_the_arrival_decide() {
    let mut attach = Attachment::new(SESSION, 42, 1200);
    attach
        .command(&json!({"type":"depart","departures":[[0,1]]}))
        .unwrap();
    attach
        .command(&json!({"type":"arrive","arrivals":[]}))
        .unwrap();
    let replied = attach.reply(Ok(json!({"ok":false,"reason":"role"})));
    assert!(replied.fatal.is_none());
    assert_eq!(replied.event["command"], "depart");
    assert_eq!(replied.next.unwrap()["type"], "attach_controllers");
}

#[test]
fn ended_reason_is_not_an_error() {
    let close = |reason: &'static [u8]| {
        quinn::ConnectionError::ApplicationClosed(quinn::ApplicationClose {
            error_code: 0u32.into(),
            reason: Bytes::from_static(reason),
        })
    };
    assert_eq!(closed_event(&close(ENDED)), json!({"event":"ended"}));
    let lost = closed_event(&close(b"host stopped"));
    assert_eq!(
        (lost["event"].as_str(), lost["code"].as_str()),
        (Some("failed"), Some("host_lost"))
    );
    assert_eq!(
        closed_event(&quinn::ConnectionError::TimedOut)["event"],
        "failed"
    );
}

#[test]
fn leave_order() {
    let mut attach = Attachment::new(SESSION, 42, 1200);
    attach
        .input(&json!({"controllers":[pad(1)]}), Instant::now())
        .unwrap();
    let mut steps = attach.leave(true).into_iter();
    let Some(Step::Datagrams(packets)) = steps.next() else {
        panic!("released state first")
    };
    let released = envelope(&frames(packets)[0]);
    assert_eq!(released["sequence"], 2);
    assert_eq!(
        released["state"]["controllers"],
        json!([{"slot":0,"generation":1,"state":released_pad()}])
    );
    assert_eq!(
        steps.next(),
        Some(Step::Request(json!({"type":"disconnect"})))
    );
    assert_eq!(steps.next(), Some(Step::Close(b"controllers left")));
    assert_eq!(steps.next(), None);
    // A refusal already freed the seats: no Disconnect, and never Close.
    assert_eq!(attach.leave(false), vec![Step::Close(LEFT)]);
}

#[test]
fn input_carries_only_pads() {
    let mut attach = Attachment::new(SESSION, 42, 1200);
    let now = Instant::now();
    // Nothing held yet: a refused state releases nothing.
    let (_, released) = attach
        .input(&json!({"controllers":[pad(1)],"touches":[{"id":0}]}), now)
        .unwrap_err();
    assert!(released.is_empty());
    for refused in [
        json!({"controllers":[pad(1)],"keyboard_keys":[30]}),
        json!({"controllers":[pad(1)],"mouse_delta":[3,0]}),
        json!({"controllers":[pad(1)],"mouse_buttons":1}),
        json!({"controllers":[pad(1)],"mouse_scroll":[0,1]}),
        json!({"controllers":[pad(1)],"touches":[{"id":0,"x":0.5,"y":0.5,"pressure":1.0}]}),
        json!({"controllers":[pad(1)],"motion_total":[1,0,0,0]}),
        json!({"controller":pad(1)["state"],"controllers":[]}),
        json!({"controllers":[pad(1)],"text":"a"}),
        json!({"keyboard_keys":[]}),
        json!([]),
    ] {
        let (error, _) = attach.input(&refused, now).unwrap_err();
        assert_eq!(error["event"], "error", "{refused}");
        assert_eq!(error["code"], "input_not_pads");
    }
    assert!(
        attach.keepalive(now + KEEPALIVE).is_empty(),
        "a refused state is not kept"
    );
    // Empty keyboard, mouse and touch fields, as a full InputState carries them, are fine.
    let full = json!({"controller":released_pad(),"controllers":[pad(1)],"keyboard_keys":[],
        "mouse_delta":[0,0],"mouse_scroll":[0,0],"mouse_buttons":0,"touches":[],"motion_total":null});
    assert_eq!(frames(attach.input(&full, now).unwrap())[0].frame_id, 1);
    // A refused state after a held A releases it at once, and the keepalive keeps it released.
    let (_, released) = attach
        .input(&json!({"controllers":[pad(1)],"keyboard_keys":[30]}), now)
        .unwrap_err();
    let release = json!([{"slot":0,"generation":1,"state":released_pad()}]);
    let sent = frames(released);
    assert_eq!(sent[0].frame_id, 2);
    assert_eq!(envelope(&sent[0])["state"]["controllers"], release);
    let renewed = frames(attach.keepalive(now + KEEPALIVE));
    assert_eq!(envelope(&renewed[0])["state"]["controllers"], release);
}

#[test]
fn feedback_is_this_attachments_and_newer() {
    let mut attach = Attachment::new(SESSION, 42, 1200);
    let frame = |epoch, frame_id| MediaFrame {
        kind: MediaKind::Feedback,
        epoch,
        pts_ns: None,
        frame_id,
        payload: br#"{"kind":"rumble","low":1.0,"high":0.0,"slot":0,"controller_generation":1}"#
            .to_vec(),
    };
    let event = attach.feedback(&frame(42, 0)).expect("first frame is 0");
    assert_eq!(
        (event["event"].as_str(), event["kind"].as_str()),
        (Some("feedback"), Some("rumble"))
    );
    assert!(attach.feedback(&frame(7, 1)).is_none(), "another epoch");
    assert!(attach.feedback(&frame(42, 0)).is_none(), "a repeat");
    assert!(attach.feedback(&frame(42, 3)).is_some());
}

/// The driver over a real QUIC connection: status, empty attach, epoch input, ended close.
#[tokio::test]
async fn joins_sends_input_and_ends_normally() -> anyhow::Result<()> {
    use mss_transport::{ServerIdentity, read_json, write_json};
    let identity = ServerIdentity::generate()?;
    let server = crate::group::testing::bind_host(&identity)?;
    let address = server.local_addr()?;
    let serving = tokio::spawn(async move {
        let connection = crate::group::testing::accept(&server).await.unwrap();
        for reply in [
            json!({"ok":true,"server_capabilities":["controller_attach"]}),
            json!({"ok":true,"epoch":77}),
        ] {
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let request: Value = read_json(&mut recv).await.unwrap();
            if reply.get("epoch").is_some() {
                assert_eq!(
                    request["action"],
                    json!({"type":"attach_controllers","session_id":SESSION,"arrivals":[]})
                );
            } else {
                assert_eq!(request["action"]["type"], "status");
            }
            write_json(&mut send, &reply).await.unwrap();
            send.finish().unwrap();
        }
        let mut assembly = Reassembler::default();
        let frame = loop {
            let packet = connection.read_datagram().await.unwrap();
            if let Some(frame) = assembly.push(&packet, Instant::now()).unwrap() {
                break frame;
            }
        };
        assert_eq!((frame.kind, frame.epoch), (MediaKind::Input, 77));
        for packet in mss_transport::fragment_epoch(
            MediaKind::Feedback,
            77,
            0,
            br#"{"kind":"rumble","slot":0}"#,
            1200,
        )
        .unwrap()
        {
            connection.send_datagram(packet).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        connection.close(0u32.into(), ENDED);
        tokio::time::sleep(Duration::from_millis(100)).await;
    });
    let (commands, mut receiver) = tokio::sync::mpsc::channel(8);
    let client = Arc::new(Client {
        stopped: Default::default(),
        commands,
        input: Mutex::new(None),
        input_wake: tokio::sync::Notify::new(),
        events: Default::default(),
        microphone: Default::default(),
        close: Default::default(),
    });
    let worker = {
        let (client, certificate) = (client.clone(), identity.certificate_der().to_vec());
        tokio::spawn(async move {
            run(address, &certificate, SESSION.into(), client, &mut receiver).await
        })
    };
    let mut events = vec![];
    tokio::time::timeout(Duration::from_secs(5), async {
        while events.last().is_none_or(|e: &Value| e["event"] != "ended") {
            while let Some(data) = client.events.lock().unwrap().pop() {
                events.push(serde_json::from_slice(&data[1..]).unwrap());
                if events.last().unwrap()["event"] == "joined" {
                    *client.input.lock().unwrap() = Some(json!({"controllers":[pad(1)]}));
                    client.input_wake.notify_one();
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    let names: Vec<_> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["joined", "feedback", "ended"]);
    tokio::time::timeout(Duration::from_secs(3), worker).await???;
    serving.await?;
    Ok(())
}
