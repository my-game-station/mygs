//! Join a game already running on a host as a controller only: no video, audio or health tick.
//! Protocol as `host/src/bin/client_io/controllers_only.rs` (studied, not shared): status must
//! list `controller_attach`, an empty `AttachControllers` gives the epoch, arrivals and
//! departures go one reliable request at a time, pad input is `fragment_epoch` datagrams with a
//! strictly increasing sequence and a keepalive inside the host's 250 ms lease, and leaving is
//! a released state, then `Disconnect`, then a close. Never `Close`: that would end the game.
//!
//! Events for `attachPoll`, one JSON object each, tagged `event`: `joined`, `reply`, `feedback`,
//! `error` (an input or command dropped), and a final `ended` (the host ended it, a normal end)
//! or `failed` with a `code`. `attachClose` leaves and frees the handle, so it has no event.
use crate::bridge::{Client, clients, event};
use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JString},
    sys::{jlong, jstring},
};
use mss_transport::{MediaFrame, MediaKind, Reassembler, bytes::Bytes, quinn};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

/// Resend the last state this often; the host releases pads not renewed within 250 ms, so
/// two lost datagrams in a row still renew in time.
const KEEPALIVE: Duration = Duration::from_millis(50);
/// The close reason of a host ending the attachment (`controller_attachments::ENDED`).
const ENDED: &[u8] = b"controllers attachment ended";
const LEFT: &[u8] = b"controllers left";
const CAPABILITY: &str = "controller_attach";
const QUEUED_REQUESTS: usize = 8;

/// `ControllerState::default()` on the wire.
fn released_pad() -> Value {
    json!({"buttons":0,"left_stick":[0.0,0.0],"right_stick":[0.0,0.0],"triggers":[0.0,0.0],
        "dpad":[0,0],"gyro":null,"acceleration":null,"touchpad":[]})
}
/// An `InputState` holding only these pads, as `controller_seats::pads_only` requires.
fn pads_state(controllers: &Value) -> Value {
    json!({"controller":released_pad(),"controllers":controllers,"keyboard_keys":[],
        "mouse_delta":[0,0],"mouse_scroll":[0,0],"mouse_buttons":0,"touches":[]})
}
fn is_zero(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(items) => items.iter().all(|v| v.is_number() && is_zero(v)),
        Value::Object(fields) => fields.values().all(is_zero),
        _ => false,
    }
}
/// The pads of a state from the app. A join never sends keyboard, mouse, touches or the
/// legacy singleton pad, and the host refuses a whole packet that carries any of them.
fn pads_only(state: &Value) -> Result<Value, String> {
    let fields = state.as_object().ok_or("input state is not an object")?;
    for (name, value) in fields {
        match name.as_str() {
            "controllers" => {}
            "controller" | "keyboard_keys" | "mouse_delta" | "mouse_scroll" | "mouse_buttons"
            | "touches" | "motion_total" | "scroll_total" | "pointer"
                if is_zero(value) => {}
            _ => return Err(format!("a joined controller sends only pads, not {name}")),
        }
    }
    match &fields.get("controllers") {
        Some(pads @ Value::Array(_)) => Ok((*pads).clone()),
        _ => Err("input state has no controllers".into()),
    }
}
/// The same slots and generations with nothing pressed.
fn released(pads: &Value) -> Value {
    pads.as_array()
        .into_iter()
        .flatten()
        .map(
            |pad| json!({"slot":pad["slot"],"generation":pad["generation"],"state":released_pad()}),
        )
        .collect()
}
fn error_event(code: &str, message: impl std::fmt::Display) -> Value {
    json!({"event":"error","code":code,"message":message.to_string()})
}

/// What the connection does next when leaving, in order.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Datagrams(Vec<Bytes>),
    Request(Value),
    Close(&'static [u8]),
}
/// The outcome of one reliable reply.
pub(crate) struct Replied {
    pub event: Value,
    /// The next queued request, now in flight.
    pub next: Option<Value>,
    /// A refusal that ends the attachment, by its code.
    pub fatal: Option<String>,
}

/// The attachment's protocol state, fed by the driver and free of the network.
pub(crate) struct Attachment {
    session: String,
    epoch: u64,
    mtu: usize,
    sequence: u64,
    /// The last pads sent and when.
    last: Option<(Value, Instant)>,
    queue: VecDeque<(&'static str, Value)>,
    in_flight: Option<&'static str>,
    feedback: Option<u64>,
}
impl Attachment {
    pub fn new(session: &str, epoch: u64, mtu: usize) -> Self {
        Self {
            session: session.into(),
            epoch,
            mtu: mtu.min(1200),
            sequence: 0,
            last: None,
            queue: VecDeque::new(),
            in_flight: None,
            feedback: None,
        }
    }
    fn packets(&mut self, controllers: &Value) -> Result<Vec<Bytes>, Value> {
        self.sequence += 1;
        let envelope = json!({"session_id":self.session,"sequence":self.sequence,"state":pads_state(controllers)});
        mss_transport::fragment_epoch(
            MediaKind::Input,
            self.epoch,
            self.sequence,
            envelope.to_string().as_bytes(),
            self.mtu,
        )
        .map_err(|e| error_event("input_not_sent", e))
    }
    /// A new state from the app: its datagrams. A dropped state gives its error event and
    /// releases the pads held so far, so nothing stays pressed on the host.
    pub fn input(
        &mut self,
        state: &Value,
        now: Instant,
    ) -> Result<Vec<Bytes>, (Value, Vec<Bytes>)> {
        let pads = match pads_only(state) {
            Ok(pads) => pads,
            Err(e) => {
                let released = self.last.take().map(|(pads, _)| released(&pads));
                let packets = match released {
                    Some(released) => {
                        let packets = self.packets(&released).unwrap_or_default();
                        self.last = Some((released, now));
                        packets
                    }
                    None => vec![],
                };
                return Err((error_event("input_not_pads", e), packets));
            }
        };
        let packets = self.packets(&pads).map_err(|e| (e, vec![]))?;
        self.last = Some((pads, now));
        Ok(packets)
    }
    /// The last state again once `KEEPALIVE` passed without a send.
    pub fn keepalive(&mut self, now: Instant) -> Vec<Bytes> {
        let Some((pads, sent)) = self.last.take() else {
            return vec![];
        };
        if now.duration_since(sent) < KEEPALIVE {
            self.last = Some((pads, sent));
            return vec![];
        }
        let packets = self.packets(&pads).unwrap_or_default();
        self.last = Some((pads, now));
        packets
    }
    /// An `arrive` or `depart` from the app: the action to send now, if none is in flight.
    pub fn command(&mut self, command: &Value) -> Result<Option<Value>, Value> {
        let (kind, action) = match (command["type"].as_str(), command) {
            (Some("arrive"), Value::Object(c))
                if c.get("arrivals").is_some_and(Value::is_array) =>
            {
                (
                    "arrive",
                    json!({"type":"attach_controllers","session_id":self.session,"arrivals":c["arrivals"]}),
                )
            }
            (Some("depart"), Value::Object(c))
                if c.get("departures").is_some_and(Value::is_array) =>
            {
                (
                    "depart",
                    json!({"type":"depart_controllers","departures":c["departures"]}),
                )
            }
            _ => return Err(error_event("invalid_command", "unknown controller command")),
        };
        if self.in_flight.is_none() {
            self.in_flight = Some(kind);
            return Ok(Some(action));
        }
        if self.queue.len() >= QUEUED_REQUESTS {
            return Err(error_event("busy", "too many controller requests waiting"));
        }
        self.queue.push_back((kind, action));
        Ok(None)
    }
    /// The host's reply to the request in flight (or the failure to get one).
    pub fn reply(&mut self, reply: Result<Value, String>) -> Replied {
        let command = self.in_flight.take().unwrap_or("unknown");
        let mut event = match reply {
            Ok(Value::Object(reply)) => Value::Object(reply),
            Ok(_) => json!({"ok":false,"message":"invalid controller reply"}),
            Err(message) => json!({"ok":false,"message":message}),
        };
        event["event"] = json!("reply");
        event["command"] = json!(command);
        // A refused departure is not fatal: the arrival that follows a swap decides.
        let fatal = (event["ok"] != true && command != "depart")
            .then(|| event["reason"].as_str().map(str::to_owned))
            .flatten();
        let next = match fatal {
            Some(_) => None,
            None => self.queue.pop_front().map(|(kind, action)| {
                self.in_flight = Some(kind);
                action
            }),
        };
        Replied { event, next, fatal }
    }
    /// A feedback frame of this attachment, newest first, as its event.
    pub fn feedback(&mut self, frame: &MediaFrame) -> Option<Value> {
        if frame.kind != MediaKind::Feedback
            || frame.epoch != self.epoch
            || self.feedback.is_some_and(|seen| frame.frame_id <= seen)
        {
            return None;
        }
        let mut value: Value = serde_json::from_slice(&frame.payload).ok()?;
        value.as_object()?;
        self.feedback = Some(frame.frame_id);
        value["event"] = json!("feedback");
        Some(value)
    }
    /// Leaving: released pads, then `Disconnect` (skipped when the host already refused),
    /// then the close.
    pub fn leave(&mut self, disconnect: bool) -> Vec<Step> {
        let mut steps = vec![];
        if let Some((pads, _)) = self.last.take()
            && let Ok(packets) = self.packets(&released(&pads))
        {
            steps.push(Step::Datagrams(packets));
        }
        if disconnect {
            steps.push(Step::Request(json!({"type":"disconnect"})));
        }
        steps.push(Step::Close(LEFT));
        steps
    }
}

/// The final event when the host closed the connection: its ending the attachment is normal.
fn closed_event(closed: &quinn::ConnectionError) -> Value {
    match closed {
        quinn::ConnectionError::ApplicationClosed(close) if close.reason.as_ref() == ENDED => {
            json!({"event":"ended"})
        }
        closed => json!({"event":"failed","code":"host_lost","message":closed.to_string()}),
    }
}
fn failed_event(e: &anyhow::Error) -> Value {
    let code = if mss_transport::is_revoked(e) {
        "revoked"
    } else {
        "host_lost"
    };
    json!({"event":"failed","code":code,"message":e.to_string()})
}
fn push(client: &Client, value: &Value) {
    event(client, 0, value.to_string().as_bytes());
}
fn send(conn: &quinn::Connection, packets: Vec<Bytes>) {
    for packet in packets {
        // A lost connection shows up on the datagram read.
        let _ = conn.send_datagram(packet);
    }
}

enum End {
    Leave,
    Refused,
    Closed(quinn::ConnectionError),
}

async fn run(
    address: std::net::SocketAddr,
    certificate: &[u8],
    session: String,
    client: Arc<Client>,
    rx: &mut tokio::sync::mpsc::Receiver<Value>,
) -> anyhow::Result<()> {
    let stopped = || async {
        while !client.stopped.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (endpoint, conn) = tokio::select! {
        result = crate::group::connect(address, certificate) => result?,
        _ = stopped() => return Ok(()),
    };
    let request = |action: Value| json!({"version":1,"action":action});
    // An unresponsive host must not hold the thread after attachClose.
    let ask = request(json!({"type":"status"}));
    let status: Value = tokio::select! {
        status = mss_transport::request(&conn, &ask) => status?,
        _ = stopped() => return Ok(()),
    };
    let supported = status["server_capabilities"]
        .as_array()
        .is_some_and(|caps| caps.iter().any(|c| c == CAPABILITY));
    let first: Value = if supported {
        let attach =
            request(json!({"type":"attach_controllers","session_id":session,"arrivals":[]}));
        tokio::select! {
            first = mss_transport::request(&conn, &attach) => first?,
            _ = stopped() => return Ok(()),
        }
    } else {
        json!({"ok":false,"reason":"unsupported"})
    };
    let epoch = first["epoch"]
        .as_u64()
        .filter(|e| first["ok"] == true && *e != 0);
    let (Some(epoch), Some(mtu)) = (epoch, conn.max_datagram_size()) else {
        let code = first["reason"].as_str().unwrap_or("refused");
        push(&client, &json!({"event":"failed","code":code}));
        conn.close(0u32.into(), LEFT);
        let _ = tokio::time::timeout(Duration::from_millis(500), endpoint.wait_idle()).await;
        return Ok(());
    };
    let mut attach = Attachment::new(&session, epoch, mtu);
    push(&client, &json!({"event":"joined"}));
    let mut assembly = Reassembler::default();
    let mut pending: Option<tokio::task::JoinHandle<anyhow::Result<Value>>> = None;
    let dispatch = |action: Value| {
        let (conn, ask) = (conn.clone(), request(action));
        tokio::spawn(async move { mss_transport::request(&conn, &ask).await })
    };
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let end = loop {
        tokio::select! {
            _ = tick.tick() => {
                if client.stopped.load(Ordering::Relaxed) { break End::Leave; }
                send(&conn, attach.keepalive(Instant::now()));
            }
            _ = client.input_wake.notified() => {
                let Some(state) = client.input.lock().unwrap().take() else { continue };
                match attach.input(&state, Instant::now()) {
                    Ok(packets) => send(&conn, packets),
                    Err((e, released)) => {
                        send(&conn, released);
                        push(&client, &e);
                    }
                }
            }
            command = rx.recv() => {
                let Some(command) = command.filter(|c| c["type"] != "shutdown") else { break End::Leave };
                match attach.command(&command) {
                    Ok(Some(action)) => pending = Some(dispatch(action)),
                    Ok(None) => {}
                    Err(e) => push(&client, &e),
                }
            }
            reply = async { match pending.as_mut() { Some(task) => task.await, None => std::future::pending().await } } => {
                pending = None;
                let reply = match reply { Ok(Ok(reply)) => Ok(reply), Ok(Err(e)) => Err(e.to_string()), Err(e) => Err(e.to_string()) };
                let replied = attach.reply(reply);
                push(&client, &replied.event);
                if let Some(code) = replied.fatal {
                    push(&client, &json!({"event":"failed","code":code}));
                    break End::Refused;
                }
                pending = replied.next.map(dispatch);
            }
            packet = conn.read_datagram() => match packet {
                Err(closed) => break End::Closed(closed),
                Ok(packet) => if let Ok(Some(frame)) = assembly.push(&packet, Instant::now())
                    && let Some(feedback) = attach.feedback(&frame)
                {
                    event(&client, 4, feedback.to_string().as_bytes());
                },
            },
        }
    };
    if let Some(task) = pending {
        task.abort();
    }
    let disconnect = match end {
        End::Closed(closed) => {
            push(&client, &closed_event(&closed));
            return Ok(());
        }
        End::Leave => true,
        End::Refused => false,
    };
    for step in attach.leave(disconnect) {
        match step {
            Step::Datagrams(packets) => send(&conn, packets),
            // The host frees the seats on close too; a lost acknowledgement only delays it.
            Step::Request(action) => {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    mss_transport::request::<_, Value>(&conn, &request(action)),
                )
                .await;
            }
            Step::Close(reason) => conn.close(0u32.into(), reason),
        }
    }
    let _ = tokio::time::timeout(Duration::from_millis(500), endpoint.wait_idle()).await;
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_attachOpen(
    mut env: JNIEnv,
    _class: JClass,
    endpoint: JString,
    cert: JByteArray,
    instance: JString,
) -> jlong {
    let result = (|| -> anyhow::Result<u64> {
        let endpoint: String = env.get_string(&endpoint)?.into();
        let certificate = env.convert_byte_array(cert)?;
        let session: String = env.get_string(&instance)?.into();
        anyhow::ensure!(
            certificate.len() <= 32768 && endpoint.len() <= 256,
            "invalid host certificate or address size"
        );
        anyhow::ensure!(
            !session.is_empty() && session.len() <= 128,
            "invalid game instance"
        );
        anyhow::ensure!(
            clients().lock().unwrap().len() < 8,
            "too many open receiver handles"
        );
        let address = endpoint.parse()?;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(8);
        let client = Arc::new(Client {
            stopped: Default::default(),
            commands: tx,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        let id = crate::bridge::NEXT.fetch_add(1, Ordering::Relaxed);
        clients().lock().unwrap().insert(id, client.clone());
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| {
                    rt.block_on(run(address, &certificate, session, client.clone(), &mut rx))
                });
            if let Err(e) = result {
                push(&client, &failed_event(&e));
            }
        });
        Ok(id)
    })();
    match result {
        Ok(id) => id as jlong,
        Err(e) => {
            let _ = env.throw_new("java/lang/IllegalArgumentException", e.to_string());
            0
        }
    }
}
fn handle(id: jlong) -> Option<Arc<Client>> {
    clients().lock().unwrap().get(&(id as u64)).cloned()
}
/// `{"type":"arrive","arrivals":[...]}` or `{"type":"depart","departures":[[slot,generation]]}`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_attachCommand(
    mut env: JNIEnv,
    _class: JClass,
    id: jlong,
    json: JString,
) {
    let command = env
        .get_string(&json)
        .ok()
        .map(String::from)
        .filter(|data| data.len() <= 65536)
        .and_then(|data| serde_json::from_str::<Value>(&data).ok());
    if let Some(client) = handle(id) {
        let taken = command.is_some_and(|c| client.commands.try_send(c).is_ok());
        if !taken {
            push(
                &client,
                &error_event("invalid_command", "controller command not taken"),
            );
        }
    }
}
/// The newest `InputState` (pads only); it replaces one not yet sent.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_attachInput(
    mut env: JNIEnv,
    _class: JClass,
    id: jlong,
    json: JString,
) {
    let state = env
        .get_string(&json)
        .ok()
        .map(String::from)
        .filter(|data| data.len() <= 65536)
        .and_then(|data| serde_json::from_str::<Value>(&data).ok());
    if let Some(client) = handle(id) {
        match state {
            Some(state) => {
                *client.input.lock().unwrap() = Some(state);
                client.input_wake.notify_one();
            }
            None => push(
                &client,
                &error_event("input_not_pads", "input state is not JSON"),
            ),
        }
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_attachPoll(
    env: JNIEnv,
    _class: JClass,
    id: jlong,
) -> jstring {
    let data = handle(id).and_then(|c| c.events.lock().unwrap().pop());
    // Every attach event is one JSON object after its queue tag.
    match data.and_then(|d| String::from_utf8(d[1..].to_vec()).ok()) {
        Some(text) => env
            .new_string(text)
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}
/// Leaves in the background (released pads, `Disconnect`, close) and frees the handle.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_attachClose(
    _env: JNIEnv,
    _class: JClass,
    id: jlong,
) {
    if let Some(c) = clients().lock().unwrap().remove(&(id as u64)) {
        c.stop();
        let _ = c.commands.try_send(json!({"type":"shutdown"}));
    }
}

#[cfg(test)]
#[path = "attach_tests.rs"]
mod tests;
