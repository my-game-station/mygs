use crate::delivery::{Delivery, LATE_WINDOW_CAP, OrderedMedia, VIDEO_FRAMES, VIDEO_WINDOW};
use anyhow::Context;
use jni::{
    JNIEnv,
    objects::{JByteArray, JByteBuffer, JClass, JString},
    sys::{jboolean, jbyteArray, jlong},
};
use mss_transport::{DeliveryWindow, MediaKind, Reassembler, UdpMediaClient, quinn};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
pub(crate) struct Client {
    pub(crate) stopped: AtomicBool,
    pub(crate) commands: tokio::sync::mpsc::Sender<Value>,
    pub(crate) input: Mutex<Option<Value>>,
    /// Wakes the worker when input arrives, so a press does not wait for the next tick.
    pub(crate) input_wake: tokio::sync::Notify,
    pub(crate) events: crate::delivery::EventMailbox,
    /// Recorded microphone frames waiting for the worker (`Native.microphone`).
    pub(crate) microphone: crate::microphone::Mailbox,
    /// Leaving with a close (`Native.closeGame`).
    pub(crate) close: crate::close_game::CloseGame,
}
impl Client {
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.input_wake.notify_one();
    }
}
static CLIENTS: OnceLock<Mutex<HashMap<u64, Arc<Client>>>> = OnceLock::new();
pub(crate) static NEXT: AtomicU64 = AtomicU64::new(1);
pub(crate) fn clients() -> &'static Mutex<HashMap<u64, Arc<Client>>> {
    CLIENTS.get_or_init(Mutex::default)
}
pub(crate) fn event(c: &Client, kind: u8, payload: &[u8]) {
    event_parts(c, kind, &[], payload);
}

/// Lifts the calling receive thread to Android's urgent display priority (nice -8). A refusal is
/// logged to the stream log and ignored.
#[cfg(target_os = "android")]
fn raise_thread_priority(c: &Client) {
    // On Linux a `who` of 0 with PRIO_PROCESS is the calling thread.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, -8) } != 0 {
        let refused = std::io::Error::last_os_error();
        event(
            c,
            7,
            format!("Receive thread priority refused: {refused}").as_bytes(),
        );
    }
}
#[cfg(not(target_os = "android"))]
fn raise_thread_priority(_: &Client) {}

fn event_parts(c: &Client, kind: u8, prefix: &[u8], payload: &[u8]) {
    if c.events.push(kind, prefix, payload).is_err() {
        c.stop();
    }
}
/// How a stream ended, for the app: a typed reason, or a hand-over to another device (typed by
/// `code: continued`, which the app checks before the reason).
enum End {
    Reason(mss_transport::CloseReason),
    Continued(Option<String>),
}
/// Every `connection_error` and `session_ended` event is built here, so none can leave without
/// a typed end: the app words it from the id and only logs `message` (the host's text).
fn end_event(action: &str, end: End, message: impl std::fmt::Display) -> Value {
    let mut event = json!({"ok":false,"mygs_action":action,"message":message.to_string()});
    match end {
        End::Reason(reason) => event["end_reason"] = json!(reason),
        End::Continued(device) => {
            event["code"] = json!("continued");
            if let Some(device) = device {
                event["device"] = json!(device);
            }
        }
    }
    event
}
fn connection_error(end: End, message: impl std::fmt::Display) -> Value {
    end_event("connection_error", end, message)
}
fn session_ended(end: End, message: impl std::fmt::Display) -> Value {
    end_event("session_ended", end, message)
}
fn continued_device(error: &quinn::ConnectionError) -> Option<String> {
    match error {
        quinn::ConnectionError::ApplicationClosed(close) => {
            mss_transport::continued_on(&close.reason)
        }
        _ => None,
    }
}

/// The `connection_error` event for a failure or a hand-over from the transport.
fn failure_event(e: &anyhow::Error) -> Value {
    use mss_transport::CloseReason;
    let close = e.downcast_ref::<quinn::ConnectionError>();
    let revoked = mss_transport::is_revoked(e);
    if !revoked && let Some(device) = close.and_then(continued_device) {
        return connection_error(End::Continued(Some(device)), e);
    }
    // The host's named reason, or a link that went silent or was reset (detected here); any
    // other failure, an old host's untyped close included, ended with no typed reason: the app
    // keeps its old words for connection-ended.
    let reason = match close {
        _ if revoked => Some(CloseReason::DeviceRevoked),
        Some(quinn::ConnectionError::ApplicationClosed(c)) => {
            CloseReason::from_close(c.error_code.into_inner(), &c.reason)
        }
        Some(quinn::ConnectionError::TimedOut | quinn::ConnectionError::Reset) => {
            Some(CloseReason::NetworkLost)
        }
        _ => None,
    };
    let mut event = connection_error(
        End::Reason(reason.unwrap_or(CloseReason::ConnectionEnded)),
        e,
    );
    if revoked {
        event["code"] = json!("revoked");
    }
    event
}
/// How the session ended, for a status reply that ended it: the host's word for
/// this session whatever else the reply says, else `connection-ended` for a host error or a failed
/// stream, else `game-ended` for a plain end.
fn status_end_reason(response: &Value, session: Option<&str>) -> mss_transport::CloseReason {
    let end = &response["session_end"];
    let said = (session.is_some() && end["session_id"].as_str() == session)
        .then(|| serde_json::from_value(end["reason"].clone()).ok())
        .flatten();
    let failed = response["ok"] != true
        || response["media_state"] == "failed"
        || response["session_error"]
            .as_str()
            .is_some_and(|e| !e.is_empty());
    said.unwrap_or(if failed {
        mss_transport::CloseReason::ConnectionEnded
    } else {
        mss_transport::CloseReason::GameEnded
    })
}
fn failure(c: &Client, e: &anyhow::Error) {
    event(c, 0, failure_event(e).to_string().as_bytes())
}
/// [`failure`] for an error on `conn`: the connection's close wins over however a read, write
/// or datagram wrapped it.
fn failure_on(c: &Client, conn: &quinn::Connection, e: anyhow::Error) {
    failure(c, &closed_error(conn.close_reason(), e))
}
/// The host's close (or a lost link) when the connection ended, else `e`. A revocation stays.
fn closed_error(close: Option<quinn::ConnectionError>, e: anyhow::Error) -> anyhow::Error {
    match close {
        _ if mss_transport::is_revoked(&e) => e,
        Some(
            close @ (quinn::ConnectionError::ApplicationClosed(_)
            | quinn::ConnectionError::TimedOut
            | quinn::ConnectionError::Reset),
        ) => anyhow::Error::new(close).context(format!("{e:#}")),
        _ => e,
    }
}
fn deliver_video(
    client: &Client,
    demux: &mut crate::demux::TsDemux,
    delivery: Delivery,
    common: bool,
    keep_decoder: bool,
) {
    if delivery.skipped != 0 && !keep_decoder {
        // Tag 5 is an ordered decoder reset, including Common AnnexB video.
        event(client, 5, b"transport_gap");
        demux.discontinuity();
    }
    if common {
        if let Some(pts) = delivery.frame.pts_ns {
            let pts = (pts / 1000).to_be_bytes();
            event_parts(client, 1, &pts, &demux.fix_up(&delivery.frame.payload));
        } else {
            drop_video(client, demux, "clocked video has no source timestamp");
        }
        return;
    }
    match demux.push(&delivery.frame.payload) {
        Ok(units) => {
            for unit in units {
                event_parts(client, 1, &unit.pts_us.to_be_bytes(), &unit.data);
            }
        }
        Err(e) => drop_video(client, demux, e),
    }
}
/// One bad frame is a lost frame, not a failed connection: a spoofed UDP packet can carry it.
fn drop_frame(client: &Client, e: impl std::fmt::Display) {
    event(client, 7, format!("MyGS media drop: {e}").as_bytes());
}
/// [`drop_frame`] for video: the decoder resets and waits for a key frame.
fn drop_video(client: &Client, demux: &mut crate::demux::TsDemux, e: impl std::fmt::Display) {
    drop_frame(client, e);
    event(client, 5, b"transport_gap");
    demux.discontinuity();
}
fn deliver_audio(
    client: &Client,
    receiver: &mut crate::audio::AudioReceiver,
    frame: mss_transport::MediaFrame,
) {
    match receiver.decode(frame) {
        Ok(chunks) => chunks.iter().for_each(|chunk| send_audio(client, chunk)),
        Err(e) => drop_frame(client, e),
    }
}
fn send_audio(client: &Client, chunk: &crate::audio::AudioChunk) {
    if let Some(pts) = chunk.pts_ns {
        event_parts(client, 3, &pts.to_be_bytes(), &chunk.data)
    } else {
        event(client, 2, &chunk.data)
    }
}
/// The input packet for `action`; typed text, hi-res scroll totals, the absolute pointer,
/// pad battery and slots past four only to a host that lists them, so an older host (which refuses unknown fields) never sees them.
fn input_packet(action: &Value, sequence: u64, text: bool, input_v2: bool) -> Value {
    let mut state = action["state"].clone();
    if let Some(state) = state.as_object_mut() {
        if !text {
            state.remove("text");
        }
        if !input_v2 {
            state.remove("scroll_total");
            state.remove("pointer");
            let pads = state.get_mut("controllers").and_then(Value::as_array_mut);
            // An older host takes four slots and refuses the whole packet past them.
            if let Some(pads) = pads {
                pads.retain(|pad| pad["slot"].as_u64().is_some_and(|slot| slot < 4));
            }
            let pads = state.get_mut("controllers").and_then(Value::as_array_mut);
            for pad in pads.into_iter().flatten() {
                if let Some(pad) = pad["state"].as_object_mut() {
                    pad.remove("battery");
                }
            }
            if let Some(pad) = state.get_mut("controller").and_then(Value::as_object_mut) {
                pad.remove("battery");
            }
        }
    }
    json!({"session_id":action["session_id"],"sequence":sequence,"state":state})
}
/// `myinput::TEXT_INPUT_CAPABILITY`.
const TEXT_CAPABILITY: &str = "text-input-v1";
fn supports_text(response: &Value) -> bool {
    lists(response, TEXT_CAPABILITY)
}
/// `myinput::INPUT_V2_CAPABILITY`: fine scroll totals and the absolute pointer.
const INPUT_V2_CAPABILITY: &str = "input-v2";
fn lists(response: &Value, capability: &str) -> bool {
    response["server_capabilities"]
        .as_array()
        .is_some_and(|caps| caps.iter().any(|c| c == capability))
}
/// The `screen_role` event when a status names a new role for this screen (`join-v1`):
/// `joined` beside the lead, or `lead` once the host promoted it. Other values are ignored.
fn role_change(status: &Value, last: &mut Option<String>) -> Option<Value> {
    let role = status["role"]
        .as_str()
        .filter(|role| ["lead", "joined"].contains(role))?;
    if last.as_deref() == Some(role) {
        return None;
    }
    *last = Some(role.to_owned());
    Some(json!({"ok": true, "mygs_action": "screen_role", "role": role}))
}
/// `mygs_host::VIEWERS_CAPABILITY`: the host takes `watch` beside the game's screen.
const VIEWERS_CAPABILITY: &str = "viewers-v1";
/// `mss_transport::MICROPHONE_CAPABILITY`: the host plays this device's microphone to the game.
const MICROPHONE_CAPABILITY: &str = mss_transport::MICROPHONE_CAPABILITY;
/// Sends the newest input state, if one is waiting, and yields so it leaves now.
async fn send_input(
    client: &Client,
    conn: &mss_transport::quinn::Connection,
    sequence: &mut u64,
    text: bool,
    input_v2: bool,
) -> anyhow::Result<()> {
    let Some(action) = client.input.lock().unwrap().take() else {
        return Ok(());
    };
    *sequence += 1;
    let input = input_packet(&action, *sequence, text, input_v2);
    for packet in mss_transport::fragment(
        MediaKind::Input,
        *sequence,
        input.to_string().as_bytes(),
        conn.max_datagram_size().unwrap_or(1200),
    )? {
        conn.send_datagram(packet)?;
    }
    flush_datagrams().await;
    Ok(())
}
/// The media loop runs on a runtime worker, so a datagram's wake puts quinn's connection
/// driver in that worker's LIFO slot, which no other worker steals: without this yield the
/// datagram waits until the loop next returns Pending, behind a run of UDP batches.
async fn flush_datagrams() {
    tokio::task::yield_now().await;
}
/// `mygs_host::launch_progress::CAPABILITY_V2`: frames that name the stages and the note.
const LAUNCH_STAGES_CAPABILITY: &str = "launch-preparation-v2";
/// The `launch_progress` event for a host progress frame: v1 `{"mygs_launch_progress":1,"phase"}`
/// gives the phase alone, v2 adds `stage`, `stages` and `note` (null when there is none).
fn launch_progress_event(frame: &Value) -> anyhow::Result<Value> {
    const STAGES: [&str; 7] = [
        "checking",
        "starting_steam",
        "signing_in",
        "installing_requirements",
        "syncing_saves",
        "starting_game",
        "playing",
    ];
    let phase = match frame["phase"].as_str() {
        Some(phase @ ("preparing" | "starting")) => phase,
        _ => anyhow::bail!("invalid launch preparation progress"),
    };
    let mut event = json!({"ok":true,"mygs_action":"launch_progress","phase":phase});
    if frame["mygs_launch_progress"] == 2
        || frame["mygs_launch_progress"] == mss_transport::GAME_READY_PROGRESS_VERSION
    {
        if frame["mygs_launch_progress"] == mss_transport::GAME_READY_PROGRESS_VERSION {
            anyhow::ensure!(
                phase == "starting" && frame["stage"] == "starting_game",
                "invalid game readiness progress"
            );
        }
        let stage = |v: &Value| v.as_str().is_some_and(|s| STAGES.contains(&s));
        anyhow::ensure!(
            stage(&frame["stage"])
                && frame["stages"]
                    .as_array()
                    .is_some_and(|all| all.iter().all(stage))
                && (frame["note"].is_null()
                    || matches!(frame["note"].as_str(), Some("slow" | "repeat"))),
            "invalid launch preparation progress"
        );
        for key in ["stage", "stages", "note"] {
            event[key] = frame[key].clone();
        }
        // A store update's progress while the launch prepares (launch-update-progress-v1).
        if let Some(progress) = frame.get("progress") {
            anyhow::ensure!(
                phase == "preparing" && progress.as_f64().is_some_and(|p| (0.0..=1.0).contains(&p)),
                "invalid launch update progress"
            );
            event["progress"] = progress.clone();
        }
    } else {
        anyhow::ensure!(
            frame["mygs_launch_progress"] == 1,
            "unsupported launch preparation progress"
        );
    }
    Ok(event)
}
/// A launch that follows the host's preparation: progress frames, each within the host's
/// heartbeat, then the final reply. A negotiated readiness wait has one startup deadline.
async fn launch_request(
    conn: &mss_transport::quinn::Connection,
    request: &Value,
    mut progress: impl FnMut(Value),
) -> anyhow::Result<Value> {
    let (mut send, mut recv) =
        tokio::time::timeout(mss_transport::CONTROL_TIMEOUT, conn.open_bi()).await??;
    mss_transport::write_json(&mut send, request).await?;
    send.finish()?;
    let mut startup = None;
    let mut ready_deadline = None;
    let per_frame = std::time::Duration::from_secs(20);
    // A launch that takes update progress may be held for a store update: its frames on top.
    let update_frames = if request["action"]["update_progress"] == true {
        mss_transport::LAUNCH_UPDATE_FRAMES
    } else {
        0
    };
    for frame in 0..=104 + update_frames {
        anyhow::ensure!(
            frame <= 80 + update_frames || ready_deadline.is_some(),
            "too many launch preparation frames"
        );
        let next = tokio::time::Instant::now() + per_frame;
        let value: Value = tokio::time::timeout_at(
            ready_deadline.map_or(next, |deadline: tokio::time::Instant| deadline.min(next)),
            mss_transport::read_json(&mut recv),
        )
        .await
        .map_err(|_| anyhow::anyhow!("game preparation stopped responding"))??;
        if value.get("mygs_launch_progress").is_none() {
            return mss_transport::decode_reply(value);
        }
        let event = launch_progress_event(&value)?;
        anyhow::ensure!(
            event.get("progress").is_none() || request["action"]["update_progress"] == true,
            "unexpected launch update progress"
        );
        if value["mygs_launch_progress"] == mss_transport::GAME_READY_PROGRESS_VERSION {
            anyhow::ensure!(
                request["action"]["game_ready_progress"] == true,
                "unexpected game readiness progress"
            );
            let start = startup.context("game readiness wait before startup")?;
            ready_deadline = Some(start + mss_transport::GAME_READY_TIMEOUT);
        } else if event["phase"] == "starting" {
            startup.get_or_insert_with(tokio::time::Instant::now);
        }
        progress(event);
    }
    anyhow::bail!("too many launch preparation frames")
}

const LIVE_CAPABILITY: &str = "session-live-v1";
const LIVE_APPLY: &str = "session.settings.apply";

#[derive(serde::Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum SessionEvent {
    #[serde(rename = "stream.format")]
    StreamFormat {
        epoch: u64,
        width: u32,
        height: u32,
        fps: u32,
        /// Only from hosts this receiver told it reads them (`live-format-v1`).
        #[serde(default)]
        codec: Option<String>,
        #[serde(default)]
        hdr: Option<bool>,
    },
    /// First-picture status from a host that supports `capture-fallback-v1`.
    #[serde(rename = "capture.status")]
    CaptureStatus {
        state: String,
        #[serde(default, rename = "code")]
        _code: Option<String>,
        #[serde(default, rename = "reason")]
        _reason: Option<String>,
        #[serde(default, rename = "switch")]
        _switch: Option<String>,
    },
    /// Only to a receiver that lists `resolution-follow-v1`: whose value decides the size, the size
    /// the game renders (null where the host cannot see it), the size streamed, and the question.
    #[serde(rename = "resolution.status")]
    ResolutionStatus {
        mode: String,
        game: Option<[u32; 2]>,
        stream: [u32; 2],
        #[serde(default)]
        ask: bool,
    },
}

/// The app's event for a `resolution.status`.
fn resolution_status_event(
    mode: &str,
    game: Option<[u32; 2]>,
    stream: [u32; 2],
    ask: bool,
) -> Value {
    json!({"ok":true,"mygs_action":"resolution_status","mode":mode,"game":game,"stream":stream,"ask":ask})
}

/// Give the app the first-picture waiting event.
fn capture_waiting_event() -> Value {
    json!({"ok":true,"mygs_action":"capture_status","state":"waiting"})
}

struct LiveEvents {
    events: tokio::sync::mpsc::Receiver<SessionEvent>,
    ready: tokio::sync::watch::Receiver<bool>,
    // Dropping the attachment cancels its reader, including partial frames.
    reader: tokio::task::JoinSet<anyhow::Result<()>>,
}

impl LiveEvents {
    fn start(conn: &mss_transport::quinn::Connection) -> Self {
        let conn = conn.clone();
        let request = json!({"version":1,"action":{"type":"session_events"}});
        let (send_event, events) = tokio::sync::mpsc::channel(1);
        let (ack, ready) = tokio::sync::watch::channel(false);
        let mut reader = tokio::task::JoinSet::new();
        reader.spawn(async move {
            let mut recv = tokio::time::timeout(mss_transport::CONTROL_TIMEOUT, async {
                let (mut send, mut recv) = conn.open_bi().await?;
                mss_transport::write_json(&mut send, &request).await?;
                send.finish()?;
                let reply: Value =
                    mss_transport::decode_reply(mss_transport::read_json(&mut recv).await?)?;
                anyhow::ensure!(reply["ok"] == true, "session events refused");
                Ok::<_, anyhow::Error>(recv)
            })
            .await
            .context("Session event subscription timed out")??;
            ack.send_replace(true);
            while let Some(event) = mss_transport::read_event_json_or_end(&mut recv)
                .await
                .context("Could not read session event")?
            {
                if send_event.send(event).await.is_err() {
                    break;
                }
            }
            Ok(())
        });
        Self {
            events,
            ready,
            reader,
        }
    }

    async fn next(&mut self) -> anyhow::Result<Option<SessionEvent>> {
        if let Some(event) = self.events.recv().await {
            return Ok(Some(event));
        }
        // Drain queued events before reporting the reader's terminal result.
        self.reader
            .join_next()
            .await
            .context("Session event reader stopped")?
            .context("Session event reader failed")??;
        Ok(None)
    }
}

/// Whether the host lists stream delivery, stream stats, Reed-Solomon video parity, drop
/// events, Reed-Solomon audio parity, frame timing, fractional frame rates, HDR metadata,
/// live format changes, reference invalidation, first-picture status and capture timing.
#[allow(clippy::type_complexity)]
fn delivery_capabilities_for(
    response: &Value,
) -> (
    bool,
    bool,
    bool,
    bool,
    bool,
    bool,
    bool,
    bool,
    bool,
    bool,
    bool,
    bool,
) {
    let supports = |name: &str| {
        response["server_capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|cap| cap == name))
    };
    (
        supports(mss_transport::STREAM_DELIVERY_CAPABILITY),
        supports(mss_transport::STREAM_STATS_CAPABILITY),
        supports(mss_transport::FEC_RS_CAPABILITY),
        supports(mss_transport::DROP_EVENTS_CAPABILITY),
        supports(mss_transport::AUDIO_FEC_RS_CAPABILITY),
        supports(mss_transport::FRAME_TIMING_CAPABILITY),
        supports(mss_transport::FRACTIONAL_FPS_CAPABILITY),
        supports(mss_transport::HDR_METADATA_CAPABILITY),
        supports(mss_transport::LIVE_FORMAT_CAPABILITY),
        supports(mss_transport::REF_INVALIDATE_CAPABILITY),
        supports(mss_transport::CAPTURE_FALLBACK_CAPABILITY),
        supports(mss_transport::FRAME_TIMING_V2_CAPABILITY),
    )
}

/// What this receiver tells a host that takes `receiver_capabilities`.
fn receiver_capabilities(
    live_format: bool,
    ref_invalidation: bool,
    capture_fallback: bool,
    own: Option<Value>,
) -> Value {
    let mut listed = vec![json!(mss_transport::HDR_METADATA_CAPABILITY)];
    if live_format {
        listed.push(json!(mss_transport::LIVE_FORMAT_CAPABILITY));
    }
    if ref_invalidation {
        listed.push(json!(mss_transport::REF_INVALIDATE_CAPABILITY));
    }
    if capture_fallback {
        listed.push(json!(mss_transport::CAPTURE_FALLBACK_CAPABILITY));
    }
    if let Some(Value::Array(own)) = own {
        listed.extend(own.into_iter().filter(Value::is_string));
    }
    json!(listed)
}

fn supports_live(response: &Value) -> bool {
    response["server_capabilities"]
        .as_array()
        .is_some_and(|capabilities| {
            capabilities
                .iter()
                .any(|capability| capability == LIVE_CAPABILITY)
        })
}

fn live_apply_error(code: &str, category: &str) -> Value {
    json!({"ok":false,"mygs_action":LIVE_APPLY,"error":{"code":code,"category":category}})
}

#[derive(Clone, Copy)]
struct ReceiverOptions {
    late_window: Duration,
    /// streaming.early_loss: give up on a lost frame when a newer frame arrives.
    early_loss: bool,
    request_recovery: bool,
    /// Loss recovery is Invalidate; kept only for a host listing `ref-invalidate-v1`. Lost
    /// frames are then reported and the decoder is not reset on a transport gap.
    ref_invalidation: bool,
    delivery_reports: bool,
    /// The host lists `drop-events-v1`: send it this receiver's drop events.
    drop_events: bool,
}

impl ReceiverOptions {
    fn take_from(action: &mut Value) -> Self {
        let action = action.as_object_mut().expect("stream action is an object");
        let late_window = action
            .remove("late_window_ms")
            .and_then(|value| value.as_u64())
            .filter(|ms| (20..=200).contains(ms))
            .map_or(VIDEO_WINDOW, Duration::from_millis);
        let early_loss = action
            .remove("early_loss")
            .is_none_or(|value| value != false);
        let loss_recovery = action.remove("loss_recovery");
        // Intra refresh reports lost frames like Invalidate; the host decides the repair.
        let ref_invalidation = loss_recovery
            .as_ref()
            .is_some_and(|v| v == "invalidate" || v == "intra_refresh");
        let request_recovery = loss_recovery.map_or_else(
            || {
                action
                    .get("capabilities")
                    .is_some_and(|caps| caps["keyframe_requests"] == true)
            },
            |value| value == "request" || value == "invalidate" || value == "intra_refresh",
        );
        Self {
            late_window,
            early_loss,
            request_recovery,
            ref_invalidation,
            delivery_reports: action.get("capabilities").is_some_and(|caps| {
                caps["adaptive_bitrate"] == true || caps["fec_adaptive"] == true
            }),
            drop_events: false,
        }
    }
}

#[derive(serde::Deserialize)]
struct MediaUdpOffer {
    port: u16,
    token: u64,
    /// sealed media, keyed from this QUIC session; absent is clear.
    #[serde(default)]
    cipher: Option<mss_transport::MediaCipher>,
}

async fn connect_media_udp(conn: quinn::Connection, offer: Value) -> Option<UdpMediaClient> {
    let offer: MediaUdpOffer = serde_json::from_value(offer).ok()?;
    let mut host = conn.remote_address();
    host.set_port(offer.port);
    let keys = match offer.cipher {
        Some(cipher) => Some(mss_transport::ReceiverKeys::derive(&conn, cipher, offer.token).ok()?),
        None => None,
    };
    // connect only binds and sends the hello. On an error the host stays on QUIC.
    UdpMediaClient::connect_sealed(host, offer.token, keys)
        .await
        .ok()
}

/// What the receiver knows about the missing video frames `missing`, for the shared gap
/// rule. `units` is None for a legacy stream whose frames are the FEC shards themselves.
fn loss_evidence<'a>(
    early_loss: bool,
    reordered: bool,
    fec: &'a mss_transport::FecDecoder,
    units: Option<&'a mss_transport::AccessUnitReassembler>,
) -> impl FnMut(std::ops::Range<u64>) -> mss_transport::LossEvidence + 'a {
    move |missing| mss_transport::LossEvidence {
        early_loss,
        newer_arrived: true,
        reordered,
        // shortcut: only the first 8 missing frames are checked, a longer gap is a burst.
        fec_can_complete: missing.take(8).any(|id| match units {
            Some(units) => units.fec_can_complete(id, fec),
            None => fec.awaiting_parity(MediaKind::Video, id).is_some(),
        }),
    }
}

/// The reply's Opus frame duration (absent is 5 ms) and whether the host sends no audio.
/// The stream request asks for audio off or another audio packet length.
fn wants_audio_stream_fields(action: &Value) -> bool {
    ["audio", "audio_frame_ms"]
        .iter()
        .any(|field| action["capabilities"].get(field).is_some())
}

/// A stream without audio plays its video as any other: nothing waits for audio.
fn stream_audio(response: &Value) -> anyhow::Result<(u8, bool)> {
    let frame_ms = match &response["audio_frame_ms"] {
        Value::Null => 5,
        value => value
            .as_u64()
            .and_then(|ms| u8::try_from(ms).ok())
            .filter(|ms| mss_audio::FRAME_MS.contains(ms))
            .ok_or_else(|| anyhow::anyhow!("invalid audio frame duration"))?,
    };
    Ok((frame_ms, response["audio_off"] == true))
}

const DROP_REPORT_PERIOD: Duration = Duration::from_millis(500);
/// Host status requests in a row (one a second, 3 s each) that may go unanswered before the
/// stream ends: one slow reply on a busy Wi-Fi link used to end it.
const STATUS_MISSES: u8 = 4;

struct ReceiverMedia {
    epoch: u64,
    common_clock: bool,
    codec: crate::recovery::Codec,
    audio_codec: mss_audio::AudioCodec,
    audio_delay: u32,
    /// 2, or the 6 or 8 the stream reply negotiated.
    audio_channels: u8,
    /// The reply's `audio_frame_ms`: 5, or 10.
    audio_frame_ms: u8,
    assembly: Reassembler,
    shard_scratch: Vec<u8>,
    fec: mss_transport::FecDecoder,
    units: mss_transport::AccessUnitReassembler,
    demux: crate::demux::TsDemux,
    options: ReceiverOptions,
    matrix: Option<mss_transport::matrix_rx::MatrixRx>,
    delivery: DeliveryWindow,
    stats: mss_transport::StreamStats,
    quic_sequence: mss_transport::QuicMediaSequence,
    udp: bool,
    /// UDP datagrams dropped for a non-media kind or failed validation.
    udp_rejected: u64,
    /// The host said its UDP hello never came: media takes the slower QUIC path.
    udp_blocked: bool,
    repaired_base: u64,
    legacy_repairs: u64,
    previous_cpu: Option<(Instant, Duration)>,
    video_order: OrderedMedia,
    audio_order: OrderedMedia,
    audio_decoder: crate::audio::AudioReceiver,
    reorder: mss_transport::ReorderSeen,
    audio_reorder: mss_transport::ReorderSeen,
    /// When the ordered queue last released an audio packet, and the last packet concealed on
    /// time after it.
    audio_released: Option<Instant>,
    audio_concealed: Option<Instant>,
    /// Packets concealed on time this stream, and the count the log last showed.
    concealed_on_time: u64,
    concealed_logged: u64,
    /// When the last drop report went to the host; `None` before the first.
    drop_report_at: Option<Instant>,
    drop_sequence: u32,
    /// Reference invalidation: first unit of a loss the decoder can still recover from.
    lost_from: Option<u64>,
    lost_reports: u8,
    last_video_id: u64,
    /// The host's `(first, at)`: unit `at` references no unit from `first` on.
    recovery_point: Option<(u64, u64)>,
}

/// Turns the SPS fix-up on for an H.264 stream. True when units went out unpatched until now
/// (or no stream runs), so the caller asks for a key frame only then.
fn enable_sps_patch(media: Option<&mut ReceiverMedia>) -> bool {
    let Some(media) = media else { return true };
    let was_on = media.demux.patch_sps;
    media.demux.patch_sps = media.codec == crate::recovery::Codec::H264;
    !was_on
}

impl ReceiverMedia {
    /// Rebuilds the audio decoder for the reply's surround layout (6 or 8 channels).
    fn with_audio_channels(mut self, channels: u8) -> anyhow::Result<Self> {
        self.audio_decoder = crate::audio::AudioReceiver::with_delay(
            self.audio_codec,
            self.epoch,
            self.audio_delay,
            channels,
        )?;
        self.audio_decoder.set_frame_ms(self.audio_frame_ms)?;
        self.audio_channels = channels;
        Ok(self)
    }
    /// The reply's Opus frame duration; set it before the layout, which builds the decoder.
    fn with_audio_frame(mut self, frame_ms: u8) -> Self {
        self.audio_frame_ms = frame_ms;
        self
    }
    fn new(
        epoch: u64,
        common_clock: bool,
        codec: crate::recovery::Codec,
        audio_codec: mss_audio::AudioCodec,
        audio_delay: u32,
        options: ReceiverOptions,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            epoch,
            common_clock,
            codec,
            audio_codec,
            audio_delay,
            audio_channels: 2,
            audio_frame_ms: 5,
            assembly: Reassembler::default(),
            shard_scratch: Vec::new(),
            matrix: None,
            fec: Default::default(),
            units: Default::default(),
            demux: crate::demux::TsDemux::new(),
            options,
            delivery: DeliveryWindow::new(Instant::now()),
            stats: Default::default(),
            quic_sequence: Default::default(),
            udp: false,
            udp_rejected: 0,
            udp_blocked: false,
            repaired_base: 0,
            legacy_repairs: 0,
            previous_cpu: crate::cpu_diagnostics::process_time().map(|cpu| (Instant::now(), cpu)),
            drop_report_at: None,
            drop_sequence: 0,
            video_order: OrderedMedia::new(options.late_window, VIDEO_FRAMES)
                .adaptive(LATE_WINDOW_CAP),
            audio_order: OrderedMedia::new(Duration::from_millis(20), 8),
            audio_decoder: crate::audio::AudioReceiver::with_delay(
                audio_codec,
                epoch,
                audio_delay,
                2,
            )?,
            reorder: Default::default(),
            audio_reorder: Default::default(),
            audio_released: None,
            audio_concealed: None,
            concealed_on_time: 0,
            concealed_logged: 0,
            lost_from: None,
            lost_reports: 0,
            last_video_id: 0,
            recovery_point: None,
        })
    }

    /// streaming.early_loss: an audio gap is released once the next FEC group arrives
    /// (Off: the fixed 20 ms hold).
    fn drain_audio(&mut self, now: Instant) -> Vec<Delivery> {
        if self.audio_order.take_late_frames() > 0 {
            self.audio_reorder.mark(now);
        }
        let held = self.audio_order.held();
        let early_loss = self.options.early_loss;
        let reordered = self.reorder.recent(now) || self.audio_reorder.recent(now);
        self.audio_order.drain_with(now, &mut |missing| {
            mss_transport::audio_loss_evidence(missing, &held, now, early_loss, reordered)
        })
    }

    fn push_audio(&mut self, frame: mss_transport::MediaFrame, now: Instant) -> Vec<Delivery> {
        if self.audio_decoder.resumes(&frame) {
            self.audio_order.rewind(frame.frame_id);
        }
        let mut out = self.audio_order.push(frame, now);
        out.extend(self.drain_audio(now));
        out
    }

    fn drain_video(&mut self, now: Instant) -> Vec<Delivery> {
        let mut evidence = loss_evidence(
            self.options.early_loss,
            self.reorder.recent(now),
            &self.fec,
            self.common_clock.then_some(&self.units),
        );
        self.video_order.drain_with(now, &mut evidence)
    }

    fn push_video(&mut self, frame: mss_transport::MediaFrame, now: Instant) -> Vec<Delivery> {
        let mut evidence = loss_evidence(
            self.options.early_loss,
            self.reorder.recent(now),
            &self.fec,
            self.common_clock.then_some(&self.units),
        );
        self.video_order.push_with(frame, now, &mut evidence)
    }

    fn switch_format(&mut self, client: &Client, format: SessionEvent) -> anyhow::Result<()> {
        let SessionEvent::StreamFormat {
            epoch,
            width,
            height,
            fps,
            codec: codec_name,
            hdr,
        } = format
        else {
            return Ok(());
        };
        if epoch <= self.epoch {
            return Ok(());
        }
        // A codec change rebuilds the decoder for it; absent, the codec stays.
        let codec = match codec_name.as_deref() {
            None => self.codec,
            Some(name @ ("h264" | "hevc" | "av1")) => crate::recovery::Codec::parse(name),
            Some(_) => anyhow::bail!("invalid live stream codec"),
        };
        anyhow::ensure!(
            self.epoch.checked_add(1) == Some(epoch)
                && (64..=8192).contains(&width)
                && (64..=8192).contains(&height)
                && (1..=240).contains(&fps)
                && !(hdr == Some(true) && codec == crate::recovery::Codec::H264),
            "invalid live stream format"
        );
        let mut next = Self::new(
            epoch,
            self.common_clock,
            codec,
            self.audio_codec,
            self.audio_delay,
            self.options,
        )?
        .with_audio_frame(self.audio_frame_ms)
        .with_audio_channels(self.audio_channels)?;
        let mut control = json!({"mygs_action":"stream_format","ok":true,"epoch":epoch,
            "width":width,"height":height,"fps":fps});
        if let Some(name) = codec_name {
            control["codec"] = json!(name);
        }
        if let Some(hdr) = hdr {
            control["hdr"] = json!(hdr);
        }
        client
            .events
            .lock()
            .unwrap()
            .switch_video(codec, control.to_string().as_bytes())
            .map_err(anyhow::Error::msg)?;
        next.matrix = self.matrix.take();
        next.stats = std::mem::take(&mut self.stats);
        next.quic_sequence = std::mem::take(&mut self.quic_sequence);
        next.quic_sequence.take();
        next.udp = self.udp;
        next.udp_rejected = self.udp_rejected;
        next.udp_blocked = self.udp_blocked;
        next.repaired_base = self.repaired_frames();
        next.reorder = self.reorder.next_epoch();
        next.audio_reorder = self.audio_reorder.next_epoch();
        next.drop_report_at = self.drop_report_at;
        next.drop_sequence = self.drop_sequence;
        // The decoder's SPS fix-up outlives the epoch, or the new epoch's first key frame goes out unpatched.
        next.demux.patch_sps = self.demux.patch_sps && codec == crate::recovery::Codec::H264;
        *self = next;
        Ok(())
    }

    fn repaired_frames(&self) -> u64 {
        self.repaired_base + self.legacy_repairs + self.units.repaired_frames()
    }

    fn sample_stats(
        &mut self,
        client: &Client,
        conn: &quinn::Connection,
        now: Instant,
        udp: Option<&UdpMediaClient>,
    ) -> anyhow::Result<()> {
        if self.options.drop_events && conn.max_datagram_size().is_some() {
            self.send_drops(client, conn, now)?;
        }
        let repaired = self.repaired_frames();
        if let Some(report) = self.delivery.sample(now, udp) {
            let mut network = self.stats.record(
                report,
                self.udp,
                udp.map(UdpMediaClient::delivery_totals),
                self.quic_sequence.take(),
                repaired,
            );
            network.kernel_drops = udp.and_then(UdpMediaClient::kernel_drops);
            network.capture_ms = self.assembly.take_capture_time_ms();
            network.host_ms = self.assembly.take_host_time_ms();
            network.rtt_ms = Some(conn.rtt().as_secs_f64() * 1000.0);
            let cpu = crate::cpu_diagnostics::process_time().and_then(|cpu| {
                let (at, previous) = self.previous_cpu.replace((now, cpu))?;
                Some(
                    cpu.saturating_sub(previous).as_secs_f64()
                        / now.duration_since(at).as_secs_f64(),
                )
            });
            let mut events = client.events.lock().unwrap();
            events.update_stats(network, cpu, self.udp_blocked);
            drop(events);
            if self.concealed_on_time != self.concealed_logged {
                self.concealed_logged = self.concealed_on_time;
                let line = format!("audio_conceal onTime={}", self.concealed_on_time);
                event(client, 7, line.as_bytes());
            }
            if self.options.delivery_reports && conn.max_datagram_size().is_some() {
                self.delivery.send_report(conn, self.epoch, report)?;
            }
        }
        Ok(())
    }

    /// Every `DROP_REPORT_PERIOD`, the drops since the last report, even none, so the host
    /// knows this receiver reports.
    fn send_drops(
        &mut self,
        client: &Client,
        conn: &quinn::Connection,
        now: Instant,
    ) -> anyhow::Result<()> {
        let Some(at) = self.drop_report_at else {
            // Drops of an earlier stream belong to no session on this host.
            client.events.lock().unwrap().host_drops = Default::default();
            self.drop_report_at = Some(now);
            return Ok(());
        };
        if now.saturating_duration_since(at) < DROP_REPORT_PERIOD {
            return Ok(());
        }
        let report = client
            .events
            .lock()
            .unwrap()
            .host_drops
            .take_report(self.drop_sequence, now);
        self.drop_sequence = self.drop_sequence.wrapping_add(1);
        self.drop_report_at = Some(now);
        self.delivery
            .send_control(conn, self.epoch, &report.encode())
    }

    fn drain(&mut self, client: &Client, now: Instant) {
        self.fec.expire(now);
        self.units.expire(now);
        self.assembly.expire(now);
        let video = self.drain_video(now);
        self.deliver_ordered_video(client, now, video);
        let audio = self.drain_audio(now);
        self.deliver_ordered_audio(client, now, audio);
        self.conceal_audio(client, client.events.audio_dry_at(), now);
    }

    fn deliver_ordered_video(&mut self, client: &Client, now: Instant, video: Vec<Delivery>) {
        client.events.record_drops(&mut self.video_order.drops);
        if let Some(window) = self.video_order.take_window_change() {
            client.events.set_late_window(window);
        }
        let late = self.video_order.take_late_frames();
        for _ in 0..late {
            // A frame the queue had given up on did arrive: wait for the next ones.
            self.reorder.mark(now);
            self.delivery.late_video();
        }
        for delivery in video {
            if let Some(matrix) = &mut self.matrix {
                matrix.ordered(now, delivery.frame.payload.len(), delivery.skipped);
            }
            self.delivery
                .ordered_video(delivery.frame.payload.len(), delivery.skipped);
            let keep_decoder = self.options.ref_invalidation && self.common_clock;
            if keep_decoder {
                self.track_loss(client, &delivery);
            }
            deliver_video(
                client,
                &mut self.demux,
                delivery,
                self.common_clock,
                keep_decoder,
            );
        }
    }

    /// Reference invalidation: a gap closes the gate without a decoder reset, and the unit
    /// the host names a recovery point for a loss at or before ours opens it again.
    fn track_loss(&mut self, client: &Client, delivery: &Delivery) {
        let id = delivery.frame.frame_id;
        let mut events = client.events.lock().unwrap();
        if delivery.skipped != 0 && events.soft_gap() {
            self.lost_from = Some(id.saturating_sub(delivery.skipped));
            self.lost_reports = 0;
        }
        if let (Some(lost), Some((first, at))) = (self.lost_from, self.recovery_point)
            && at == id
            && first <= lost
        {
            events.resume_video();
        }
        self.last_video_id = id;
    }

    /// The lost units `(first, last)` to report in place of a keyframe request, counted as
    /// one report. None once the decoder was reset or recovered, and after three reports
    /// without a recovery (then a keyframe is asked).
    fn lost_frames(&mut self, client: &Client) -> Option<(u64, u64)> {
        let first = self.lost_from?;
        if self.lost_reports >= 3 || !client.events.lock().unwrap().can_resume() {
            self.lost_from = None;
            self.recovery_point = None;
            return None;
        }
        self.lost_reports += 1;
        Some((first, self.last_video_id.max(first)))
    }

    /// QUIC is pinned, so its validation errors stay fatal. A UDP packet is only gated by a
    /// cleartext token and a spoofable address, so a bad one is dropped and counted.
    fn receive(
        &mut self,
        client: &Client,
        packet: &[u8],
        udp: bool,
        input_epoch: u64,
        feedback_sequence: &mut Option<u64>,
        now: Instant,
    ) -> anyhow::Result<()> {
        match self.receive_packet(client, packet, udp, input_epoch, feedback_sequence, now) {
            Err(_) if udp => {
                self.udp_rejected += 1;
                Ok(())
            }
            result => result,
        }
    }

    fn receive_packet(
        &mut self,
        client: &Client,
        packet: &[u8],
        udp: bool,
        input_epoch: u64,
        feedback_sequence: &mut Option<u64>,
        now: Instant,
    ) -> anyhow::Result<()> {
        let frame = match self
            .assembly
            .push_reusing(packet, now, &mut self.shard_scratch)
        {
            Ok(Some(frame)) => frame,
            Ok(None) => return Ok(()),
            Err(err) if udp => return Err(err),
            Err(err) => {
                failure(client, &err);
                return Ok(());
            }
        };
        // The host sends only media over UDP; feedback and controller audio stay on QUIC.
        anyhow::ensure!(
            !udp || matches!(
                frame.kind,
                MediaKind::Video | MediaKind::Audio | MediaKind::Parity
            ),
            "non-media kind over UDP"
        );
        if mss_transport::is_udp_blocked_notice(&frame) {
            // Logged (the host repeats it up to three times); the stats carry it to the stream UI.
            self.udp_blocked = true;
            let line = format!(
                "MyGS media notice: {}: {}",
                mss_transport::UDP_BLOCKED_CODE,
                mss_transport::UDP_BLOCKED_TEXT
            );
            event(client, 7, line.as_bytes());
            return Ok(());
        }
        if frame.kind == MediaKind::Feedback {
            if frame.epoch == input_epoch
                && feedback_sequence.is_none_or(|seq| frame.frame_id > seq)
            {
                *feedback_sequence = Some(frame.frame_id);
                event(client, 4, &frame.payload);
            }
            return Ok(());
        }
        if frame.epoch != self.epoch {
            return Ok(());
        }
        self.delivery.received(&frame);
        if frame.kind == MediaKind::Video {
            // The plain ID: FEC marker bits come and go with the adaptive ratio.
            self.reorder
                .arrived(mss_transport::fec_source_id(frame.frame_id), udp, now);
        } else if frame.kind == MediaKind::Audio {
            self.audio_reorder
                .arrived(mss_transport::fec_source_id(frame.frame_id), udp, now);
        }
        let frames = match self.fec.push_pair(frame, now) {
            Ok(frames) => frames,
            Err(err) if udp => return Err(err),
            Err(err) => {
                failure(client, &err);
                return Ok(());
            }
        };
        // A Reed-Solomon block can rebuild several shards on one arrival.
        let rebuilt = self.fec.take_repaired();
        for (frame, repaired) in frames
            .into_iter()
            .zip([false, true])
            .chain(rebuilt.into_iter().map(|frame| (Some(frame), true)))
        {
            let Some(frame) = frame else { continue };
            match frame.kind {
                MediaKind::Video => {
                    let ready = if self.common_clock {
                        let ready = self.units.push_shard(&frame, now, repaired)?;
                        // Keep one MTU-sized allocation for the next wire shard.
                        if !repaired && frame.payload.capacity() <= 2048 {
                            self.shard_scratch = frame.payload;
                        }
                        ready
                    } else {
                        self.legacy_repairs += u64::from(repaired);
                        Some(frame)
                    };
                    if let Some(frame) = ready {
                        let video = self.push_video(frame, now);
                        self.deliver_ordered_video(client, now, video);
                    }
                }
                MediaKind::Audio => {
                    anyhow::ensure!(
                        !self.common_clock || frame.pts_ns.is_some(),
                        "clocked audio timestamp missing"
                    );
                    let audio = self.push_audio(frame, now);
                    self.deliver_ordered_audio(client, now, audio);
                }
                MediaKind::Control if self.options.ref_invalidation => {
                    if let Some(point) = mss_transport::decode_frames_lost(&frame.payload) {
                        self.recovery_point = Some(point);
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
}

pub(crate) async fn run_client(
    address: std::net::SocketAddr,
    certificate: &[u8],
    client: Arc<Client>,
    rx: &mut tokio::sync::mpsc::Receiver<Value>,
) -> anyhow::Result<()> {
    let (endpoint, conn) = tokio::select! {
        result=crate::group::connect(address,certificate)=>result?,
        // A close still needs the connection: it goes out as soon as that stands.
        _=async { while !client.stopped.load(Ordering::Relaxed) || client.close.asked() { tokio::time::sleep(std::time::Duration::from_millis(20)).await; } }=>return Ok(()),
    };
    let Err(e) = run_connected(&endpoint, &conn, client, rx).await else {
        return Ok(());
    };
    // A stream read, write or datagram can wrap the same application close differently.
    let e = closed_error(conn.close_reason(), e);
    // An error exit skips the loop's own close: tell the host now, before the runtime drops,
    // so it does not keep the attachment and its media until the idle timeout.
    conn.close(0u32.into(), b"Android client failed");
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), endpoint.wait_idle()).await;
    Err(e)
}

fn keyframe_due(
    request_recovery: bool,
    epoch: u64,
    input_epoch: u64,
    needs_keyframe: bool,
    last_request: Option<Instant>,
    now: Instant,
) -> bool {
    (request_recovery || epoch != input_epoch)
        && needs_keyframe
        && last_request.is_none_or(|at| now.duration_since(at) >= Duration::from_millis(100))
}

async fn stopped(client: &Client) {
    while !client.stopped.load(Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Controller arrivals on their way to the host, one at a time and in order. The host answers
/// only once it has built the pad, which can take seconds: the stream goes on meanwhile.
#[derive(Default)]
struct Arrivals {
    waiting: std::collections::VecDeque<Value>,
    asked: Option<tokio::task::JoinHandle<anyhow::Result<Value>>>,
}
impl Arrivals {
    fn is_empty(&self) -> bool {
        self.asked.is_none() && self.waiting.is_empty()
    }
    fn ask(&mut self, conn: &quinn::Connection) {
        if self.asked.is_none()
            && let Some(action) = self.waiting.pop_front()
        {
            let peer = conn.clone();
            let request = json!({"version":1,"action":action});
            self.asked = Some(tokio::spawn(async move {
                mss_transport::request(&peer, &request).await
            }));
        }
    }
    /// The next reply as its event; pending while none is on its way.
    async fn reply(&mut self, conn: &quinn::Connection) -> anyhow::Result<Value> {
        let Some(asked) = self.asked.as_mut() else {
            return std::future::pending().await;
        };
        let reply = asked.await;
        self.asked = None;
        self.ask(conn);
        let mut reply = reply??;
        anyhow::ensure!(reply.is_object(), "invalid control response");
        reply["mygs_action"] = json!("controllers");
        Ok(reply)
    }
}
impl Drop for Arrivals {
    fn drop(&mut self) {
        if let Some(asked) = &self.asked {
            asked.abort();
        }
    }
}

async fn run_connected(
    endpoint: &quinn::Endpoint,
    conn: &quinn::Connection,
    client: Arc<Client>,
    rx: &mut tokio::sync::mpsc::Receiver<Value>,
) -> anyhow::Result<()> {
    event(&client, 0, b"{\"ok\":true,\"message\":\"Connected\"}");
    let mut media: Option<ReceiverMedia> = None;
    let mut udp_media: Option<UdpMediaClient> = None;
    let mut udp_setup = tokio::task::JoinSet::new();
    let mut udp_batch = mss_transport::UdpMediaBatch::default();
    let mut cpu_tasks = tokio::task::JoinSet::new();
    let mut live_capability = None;
    let mut delivery_capabilities = None;
    // Whether the host types text: unknown (sent as no) until its first Status reply.
    let mut text_input: Option<bool> = None;
    let mut input_v2: Option<bool> = None;
    // Whether the host takes the microphone: unknown (nothing is sent) until its Status reply.
    let mut microphone: Option<bool> = None;
    let mut live_codec: Option<bool> = None;
    let mut microphone_sender = crate::microphone::Sender::default();
    let mut live_events: Option<LiveEvents> = None;
    let mut live_finished = false;
    let mut live_apply: tokio::task::JoinSet<anyhow::Result<Value>> = tokio::task::JoinSet::new();
    let mut arrivals = Arrivals::default();
    let mut last_keyframe_request: Option<Instant> = None;
    // Set by the receiver once its decoder is one the quirks table flags for the H.264 SPS fix-up.
    let mut sps_patch = false;
    let mut control_sequence = 0;
    let mut input_sequence = 0u64;
    let mut owns_session = false;
    // This connection watches another device's game (`Action::Watch`): no input, no live settings.
    let mut watching = false;
    // The screen's role as the host last named it (`join-v1`): "joined", or "lead" once promoted.
    let mut screen_role: Option<String> = None;
    let mut normal_stop = false;
    let mut input_epoch = 0;
    let mut active_session: Option<String> = None;
    let mut health_session: Option<String> = None;
    let mut media_state: Option<String> = None;
    let mut feedback_sequence: Option<u64> = None;
    let mut health_tick = tokio::time::interval(std::time::Duration::from_secs(1));
    // Ticks missed while no media ran (or a reply was slow) must not burst out as requests.
    health_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut health: Option<tokio::task::JoinHandle<anyhow::Result<Value>>> = None;
    let mut missed_status = 0u8;
    // At most one host metrics request in flight; another asked for meanwhile is dropped.
    let mut metrics: Option<tokio::task::JoinHandle<anyhow::Result<Value>>> = None;
    let mut decoder_failed: Option<tokio::task::JoinHandle<anyhow::Result<Value>>> = None;
    // Keep the active stream's gap recovery and diagnostics cadence. Idle
    // connections can sleep until input, control or shutdown wakes the loop.
    let mut matrix_diagnostics = false;
    let mut stop_tick = tokio::time::interval(std::time::Duration::from_millis(5));
    stop_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if client.stopped.load(Ordering::Relaxed) {
            normal_stop = true;
            break;
        }
        tokio::select! {
            _ = stop_tick.tick(), if media.is_some() => {
                send_input(&client,conn,&mut input_sequence,text_input==Some(true),input_v2==Some(true)).await?;
                if let Some(media) = &mut media {
                    let now = Instant::now();
                    media.drain(&client, now);
                    let needs_keyframe = client.events.lock().unwrap().needs_keyframe();
                    if keyframe_due(media.options.request_recovery, media.epoch, input_epoch,
                        needs_keyframe, last_keyframe_request, now)
                        && let Some(mtu) = conn.max_datagram_size()
                    {
                        last_keyframe_request = Some(now);
                        // A host with reference invalidation repairs named lost frames without a keyframe.
                        let payload = media.lost_frames(&client).map_or_else(
                            || vec![mss_transport::CONTROL_KEYFRAME],
                            |(first, last)| mss_transport::encode_frames_lost(first, last));
                        for part in mss_transport::fragment_epoch(MediaKind::Control, media.epoch,
                            control_sequence, &payload, mtu.min(1200))? {
                            conn.send_datagram(part)?;
                        }
                        flush_datagrams().await;
                        control_sequence += 1;
                        if let Some(matrix) = &mut media.matrix { matrix.requested_keyframe(); }
                    }
                    media.sample_stats(&client, conn, now, udp_media.as_ref())?;
                    let repairs = media.repaired_frames();
                    if let Some(line) = media.matrix.as_mut()
                        .and_then(|matrix| matrix.sample(now, repairs, udp_media.as_ref(), false))
                    {
                        event(&client, 7, line.as_bytes());
                    }
                }
            }
            _ = client.input_wake.notified() => {
                if client.stopped.load(Ordering::Relaxed) { normal_stop=true;break; }
                send_input(&client,conn,&mut input_sequence,text_input==Some(true),input_v2==Some(true)).await?;
                microphone_sender.send(&client.microphone, microphone==Some(true) && media.is_some(), input_epoch, conn);
                flush_datagrams().await;
            }
            // The host answers a connection's requests in order: a status asked behind an arrival would
            // wait for the pad, be given up here, and end the connection there.
            _ = health_tick.tick(), if media.is_some() && health.is_none() && arrivals.is_empty() => {
                let peer=conn.clone();
                health_session=active_session.clone();
                health=Some(tokio::spawn(async move {
                    let request=json!({"version":1,"action":{"type":"status"}});
                    // Null is a status that did not answer in time: the link may only be slow.
                    tokio::time::timeout(std::time::Duration::from_secs(3),mss_transport::request(&peer,&request)).await.unwrap_or(Ok(Value::Null))
                }));
            }
            response = async {match health.as_mut(){Some(task)=>task.await,None=>std::future::pending().await}} => {
                health=None;
                arrivals.ask(conn);
                // A completed health request belongs to its initiating attach.
                // Ignore stale replies rather than cancelling a control stream
                // while the host may still be finishing its response.
                if health_session.take()!=active_session {continue;}
                let response=match response {Ok(Ok(response))=>response,Ok(Err(e))=>{failure_on(&client,conn,e);break;},Err(e)=>{failure_on(&client,conn,anyhow::Error::new(e));break;}};
                if response.is_null() {
                    // A slow status ends nothing while media and the connection live: QUIC's own
                    // idle timeout ends a dead link. Only a run of misses ends the stream.
                    missed_status += 1;
                    event(&client, 7, format!("Host status slow: {missed_status} of {STATUS_MISSES} missed").as_bytes());
                    if missed_status >= STATUS_MISSES {
                        // No typed reason unless the connection closed: a start keeps its step.
                        failure_on(&client, conn, anyhow::anyhow!("host status timed out"));
                        break;
                    }
                    continue;
                }
                missed_status = 0;
                if let Some(changed) = role_change(&response, &mut screen_role) {
                    // Promoted: the screen's pad feedback carries the screen's epoch now.
                    if screen_role.as_deref() == Some("lead") && watching
                        && let Some(session) = &active_session
                    {
                        input_epoch = mss_transport::epoch_for_session(session)?;
                        // It plays the game now: it owns the session (its stop starts the host's
                        // grace) and takes live settings.
                        watching = false;
                        owns_session = true;
                        if live_capability == Some(true) && media.is_some() && live_events.is_none() && !live_finished {
                            live_events = Some(LiveEvents::start(conn));
                        }
                    }
                    event(&client, 0, changed.to_string().as_bytes());
                }
                if let Some(state)=response["media_state"].as_str(){
                    anyhow::ensure!(["starting","streaming","failed"].contains(&state),"unsupported media state");
                    if media_state.as_deref()!=Some(state){media_state=Some(state.to_owned());event(&client,0,json!({"ok":state!="failed","mygs_action":"media_state","media_state":state,"message":if state=="starting"{"Starting game; waiting for video"}else if state=="streaming"{"Receiving stream"}else{"The host stopped the stream"}}).to_string().as_bytes());}
                }
                let session_error=response["session_error"].as_str().filter(|s|!s.is_empty());
                let replaced=response["running"].is_string() && response["session_id"].as_str()!=active_session.as_deref();
                if response["ok"]!=true || response.get("running").is_none_or(Value::is_null) || response["media_state"]=="failed" || session_error.is_some() || replaced {
                    let message=session_error.map(str::to_owned).unwrap_or_else(||if response["ok"]!=true{response["message"].as_str().unwrap_or("The host ended the session").to_owned()}else if replaced{"Continued on another device".to_owned()}else{"Game ended".to_owned()});
                    client.events.lock().unwrap().clear_media();
                    // A hand-over seen by status: typed, so the player shows it as a normal end.
                    let end=if replaced && session_error.is_none() && response["ok"]==true {End::Continued(None)} else {End::Reason(status_end_reason(&response,active_session.as_deref()))};
                    let ended=session_ended(end,format!("{message}. Reconnect to browse or start another game."));
                    event(&client,0,ended.to_string().as_bytes());
                    break;
                }
                delivery_capabilities = Some(delivery_capabilities_for(&response));
                let text = supports_text(&response);
                if text_input != Some(text) {
                    text_input = Some(text);
                    event(&client, 0, json!({"ok":true,"mygs_action":"text_input","supported":text}).to_string().as_bytes());
                }
                let v2 = lists(&response, INPUT_V2_CAPABILITY);
                if input_v2 != Some(v2) {
                    input_v2 = Some(v2);
                    event(&client, 0, json!({"ok":true,"mygs_action":"input_v2","supported":v2}).to_string().as_bytes());
                }
                let mic = lists(&response, MICROPHONE_CAPABILITY);
                if microphone != Some(mic) {
                    microphone = Some(mic);
                    event(&client, 0, json!({"ok":true,"mygs_action":"microphone","supported":mic}).to_string().as_bytes());
                }
                // A live codec change needs the host to rebuild in place (live-format-v1), which it
                // offers only to a receiver that sent its receiver capabilities (hdr-metadata-v1).
                let codec = delivery_capabilities.is_some_and(|caps| caps.7 && caps.8);
                if live_codec != Some(codec) {
                    live_codec = Some(codec);
                    event(&client, 0, json!({"ok":true,"mygs_action":"live_codec","supported":codec}).to_string().as_bytes());
                }
                if live_capability.is_none() {
                    let supported = supports_live(&response);
                    live_capability = Some(supported);
                    if supported && !watching {
                        live_events = Some(LiveEvents::start(conn));
                    }
                }
            }
            format = async {
                match live_events.as_mut() {
                    Some(events) => events.next().await,
                    None => std::future::pending().await,
                }
            } => {
                match format {
                    Ok(Some(SessionEvent::CaptureStatus { state, .. })) => {
                        if state == "waiting" {
                            event(&client, 7, b"capture_status state=waiting");
                            event(&client, 0, capture_waiting_event().to_string().as_bytes());
                        }
                    }
                    Ok(Some(SessionEvent::ResolutionStatus { mode, game, stream, ask })) => {
                        event(&client, 7, format!("resolution_status mode={mode} game={game:?} stream={stream:?} ask={ask}").as_bytes());
                        event(&client, 0, resolution_status_event(&mode, game, stream, ask).to_string().as_bytes());
                    }
                    Ok(Some(format)) => {
                        if let Some(media) = &mut media {
                            let previous_epoch = media.epoch;
                            media.switch_format(&client, format)?;
                            if media.epoch != previous_epoch {
                                // The new epoch's IRAP gate must not wait out the old epoch's limiter.
                                last_keyframe_request = None;
                                if let Some(udp) = &udp_media { udp.reset_delivery_window(); }
                            }
                        }
                    }
                    Ok(None) => {
                        live_events = None;
                        live_finished = true;
                    }
                    Err(err) => {
                        failure_on(&client, conn, err);
                        break;
                    }
                }
            }
            Some(reply) = live_apply.join_next(), if !live_apply.is_empty() => {
                let reply = match reply {
                    Ok(Ok(mut reply)) if reply.is_object() => {
                        reply["mygs_action"] = json!(LIVE_APPLY);
                        reply
                    }
                    Ok(Err(e)) if mss_transport::is_revoked(&e) => { failure_on(&client, conn, e); break; }
                    _ => live_apply_error("action-failed", "internal"),
                };
                event(&client, 0, reply.to_string().as_bytes());
            }
            reply = async {match decoder_failed.as_mut(){Some(task)=>task.await,None=>std::future::pending().await}} => {
                decoder_failed=None;
                let ok=matches!(reply,Ok(Ok(ref reply)) if reply["ok"]==true);
                event(&client,0,json!({"ok":ok,"mygs_action":"decoder_failed"}).to_string().as_bytes());
            }
            reply = async {match metrics.as_mut(){Some(task)=>task.await,None=>std::future::pending().await}} => {
                metrics=None;
                let reply=match reply {Ok(Ok(body))=>json!({"ok":true,"mygs_action":"host_metrics","metrics":body}),_=>json!({"ok":false,"mygs_action":"host_metrics"})};
                event(&client,0,reply.to_string().as_bytes());
            }
            reply = arrivals.reply(conn) => event(&client, 0, reply?.to_string().as_bytes()),
            command = rx.recv() => {
                let Some(action) = command else { normal_stop=true;break; };
                if action["type"] == "shutdown" { normal_stop=true;break; }
                if action["type"] == "matrix_diagnostics" {
                    matrix_diagnostics = true;
                    continue;
                }
                // The receiver rebuilt its decoder: wait for a key frame and ask for one now.
                // The decoder wants patched SPS from now on: the next key frame carries one. A stream
                // already patching needs no new key frame (the command repeats on every decoder configure).
                if action["type"] == "sps_patch" {
                    sps_patch = true;
                    if enable_sps_patch(media.as_mut()) {
                        client.events.lock().unwrap().request_keyframe();
                        last_keyframe_request = None;
                    }
                    continue;
                }
                if action["type"] == "request_keyframe" {
                    client.events.lock().unwrap().request_keyframe();
                    last_keyframe_request = None;
                    continue;
                }
                // Not a control action: its own task, so the loop never waits on it.
                // The decoder gave up on this codec: a host listing live formats steps down and
                // sends a new stream format; otherwise the receiver ends the stream as before.
                if action["type"] == "decoder_failed" {
                    let live_format = delivery_capabilities.is_some_and(|caps| caps.8);
                    if live_format && media.is_some() && decoder_failed.is_none() {
                        let peer = conn.clone();
                        let request = json!({"version":1,"action":{"type":"session.decoder_failed"}});
                        decoder_failed = Some(tokio::spawn(async move { mss_transport::request::<_, Value>(&peer, &request).await }));
                    } else if decoder_failed.is_none() {
                        event(&client, 0, json!({"ok":false,"mygs_action":"decoder_failed"}).to_string().as_bytes());
                    }
                    continue;
                }
                if action["type"] == "host_metrics" {
                    if metrics.is_none() {metrics=Some(tokio::spawn(host_metrics(conn.clone())));}
                    continue;
                }
                if action["type"] == LIVE_APPLY {
                    if media.is_some()
                        && live_apply.is_empty()
                        && let Some(events) = &live_events
                    {
                        let mut ready = events.ready.clone();
                        let peer = conn.clone();
                        let request = json!({"version":1,"action":action});
                        live_apply.spawn(async move {
                            let _ = tokio::time::timeout(mss_transport::CONTROL_TIMEOUT, ready.wait_for(|ready| *ready)).await??;
                            mss_transport::request(&peer, &request).await
                        });
                    } else {
                        let reply = if media.is_none() {
                            live_apply_error("not-playing", "conflict")
                        } else if live_capability == Some(false) {
                            live_apply_error("unsupported", "unsupported")
                        } else {
                            live_apply_error("busy", "conflict")
                        };
                        event(&client, 0, reply.to_string().as_bytes());
                    }
                    continue;
                }
                if action["type"] == "controllers" {
                    arrivals.waiting.push_back(action);
                    // Never beside a status on its way: the host might take the arrival first.
                    if health.is_none() { arrivals.ask(conn); }
                    continue;
                }
                {
                    // The host takes what follows an arrival after it, as sent; a status changes nothing.
                    if action["type"] != "status" { arrivals.ask(conn); }
                    while action["type"] != "status" && !arrivals.is_empty() {
                        tokio::select! {
                            reply = arrivals.reply(conn) => event(&client, 0, reply?.to_string().as_bytes()),
                            _ = stopped(&client) => { normal_stop = true; break; }
                        }
                    }
                    if normal_stop { break; }
                    let mut action=action;
                    // The host keeps a standalone Steam launch alive only for receivers that follow its preparation.
                    if action["type"]=="launch" {action["preparation_progress"]=json!(true);}
                    let opens_media = matches!(action["type"].as_str(), Some("stream" | "watch"));
                    let mut receiver_options = opens_media
                        .then(|| ReceiverOptions::take_from(&mut action));
                    let session_bitrate = action.as_object_mut().and_then(|action| action.remove("session_bitrate")) == Some(json!(true));
                    let mut request = json!({"version":1,"action":action.clone()});
                    let mut response:Value = tokio::select! {
                        response = async {
                            // Inside the select so a close stops it; its status also fills delivery_capabilities.
                            if session_bitrate {
                                let status: Value = mss_transport::request(conn, &json!({
                                    "version":1,"action":{"type":"status"}
                                })).await?;
                                if mss_transport::connection_test::supported(&status, mss_transport::connection_test::SETTINGS_CAPABILITY)
                                    && let Some(caps) = request["action"]["capabilities"].as_object_mut()
                                {
                                    caps.insert("session_bitrate".into(), json!(true));
                                }
                                if delivery_capabilities.is_none() {
                                    delivery_capabilities = Some(delivery_capabilities_for(&status));
                                }
                            }
                            // A surround layout, a Dolby bitstream, audio off or 10 ms audio goes only to a host that lists it.
                            if mss_transport::wants_audio_output(&request["action"]) || wants_audio_stream_fields(&request["action"]) {
                                let status: Value = mss_transport::request(conn, &json!({
                                    "version":1,"action":{"type":"status"}
                                })).await?;
                                mss_transport::omit_unsupported_audio_output(&mut request["action"], &status);
                                let listed = |name: &str| status["server_capabilities"].as_array().is_some_and(|caps| caps.iter().any(|cap| cap == name));
                                mss_transport::omit_unsupported_audio_stream_fields(&mut request["action"], listed);
                            }
                            // Older hosts refuse unknown offer fields: ask for the colour options only of
                            // hosts that list them.
                            if action["type"] == "launch" && mss_transport::wants_colour_options(&request["action"]) {
                                let status: Value = mss_transport::request(conn, &json!({
                                    "version":1,"action":{"type":"status"}
                                })).await?;
                                mss_transport::omit_unsupported_colour_options(&mut request["action"], &status);
                            }
                            match action["type"].as_str() {
                                Some("launch") => {
                                    // An older host refuses the field: ask only one that lists it.
                                    let status: Value = mss_transport::request(conn, &json!({
                                        "version":1,"action":{"type":"status"}
                                    })).await?;
                                    mss_transport::omit_unsupported_follow(&mut request["action"], &status);
                                    if lists(&status, LAUNCH_STAGES_CAPABILITY) {
                                        request["action"]["preparation_stages"] = json!(true);
                                        if lists(&status, mss_transport::GAME_READY_PROGRESS_CAPABILITY) {
                                            request["action"]["game_ready_progress"] = json!(true);
                                        }
                                        if lists(&status, mss_transport::LAUNCH_UPDATE_PROGRESS_CAPABILITY) {
                                            request["action"]["update_progress"] = json!(true);
                                        }
                                    }
                                    launch_request(conn, &request, |progress| {
                                        event(&client,0,progress.to_string().as_bytes())
                                    }).await
                                }
                                Some("stream" | "watch") if mss_transport::has_stream_delivery_fields(&action) => {
                                    let (supported, stats_supported, rs_supported, _, audio_fec_supported, timing_supported, fractional_supported, hdr_metadata, live_format, ref_invalidate, capture_fallback, timing_v2_supported) = match delivery_capabilities {
                                        Some(supported) => supported,
                                        None => {
                                            let status: Value = mss_transport::request(conn, &json!({
                                                "version":1,"action":{"type":"status"}
                                            })).await?;
                                            let supported = delivery_capabilities_for(&status);
                                            delivery_capabilities = Some(supported);
                                            supported
                                        }
                                    };
                                    if !rs_supported {
                                        mss_transport::omit_fec_rs_field(&mut request["action"]);
                                    }
                                    if !audio_fec_supported {
                                        mss_transport::omit_audio_fec_field(&mut request["action"]);
                                    }
                                    mss_transport::set_frame_timing_fields(
                                        &mut request["action"], timing_supported, timing_v2_supported,
                                    );
                                    if !fractional_supported {
                                        mss_transport::omit_fractional_fps_field(&mut request["action"]);
                                    }
                                    // Lost frames are reported only to a host that lists reference invalidation.
                                    let ref_invalidation = hdr_metadata && ref_invalidate
                                        && receiver_options.is_some_and(|options| options.ref_invalidation);
                                    if let Some(options) = &mut receiver_options {
                                        options.ref_invalidation = ref_invalidation;
                                    }
                                    if let Some(caps) = request["action"]["capabilities"].as_object_mut() {
                                        // The screen's own entries (4:4:4) go only where the list is taken.
                                        let own = caps.remove("receiver_capabilities");
                                        if hdr_metadata {
                                            caps.insert("receiver_capabilities".into(), receiver_capabilities(live_format, ref_invalidation, capture_fallback, own));
                                        }
                                    }
                                    // A 0.30.0 host lists stream stats but refuses the decoder report.
                                    mss_transport::omit_unsupported_receiver_fields(&mut request["action"], |_| hdr_metadata);
                                    if !stats_supported {
                                        mss_transport::omit_stream_stats_fields(&mut request["action"]);
                                        if let Some(options) = &mut receiver_options {
                                            options.delivery_reports = action["capabilities"]["adaptive_bitrate"] == true;
                                        }
                                    }
                                    mss_transport::request_stream(conn, request, supported).await
                                }
                                _ => {
                                    // Without the delivery fields this host predates fractional rates too.
                                    mss_transport::omit_fractional_fps_field(&mut request["action"]);
                                    if let Some(options) = &mut receiver_options {
                                        options.ref_invalidation = false;
                                    }
                                    mss_transport::request(conn,&request).await
                                }
                            }
                        } => response?,
                        _ = stopped(&client) => {
                            // Left while the close was on its way: it is sent again below.
                            if action["type"]=="close" {client.close.ask(false);}
                            normal_stop=true;break;
                        },
                    };
                    anyhow::ensure!(response.is_object(), "invalid control response");
                    // Another device's screen plays it: say whether this one may watch beside it.
                    if matches!(action["type"].as_str(),Some("launch"|"resume")) && response["error"]["code"]=="game-on-other-screen" {
                        let status: Value = mss_transport::request(conn, &json!({
                            "version":1,"action":{"type":"status"}
                        })).await?;
                        response["viewers"] = json!(lists(&status, VIEWERS_CAPABILITY));
                    }
                    if action["type"]=="stream" && response["ok"]==true && let Some(state)=response["media_state"].as_str(){anyhow::ensure!(["starting","streaming","failed"].contains(&state),"unsupported media state");media_state=Some(state.to_owned());}
                    if response["ok"]==true && matches!(action["type"].as_str(),Some("launch"|"resume"|"stream")){owns_session=true;watching=false;}
                    response["mygs_action"] = action["type"].clone();
                    if action["type"] == "status" && response["ok"] == true {
                        let supported = supports_live(&response);
                        live_capability = Some(supported);
                        delivery_capabilities = Some(delivery_capabilities_for(&response));
                        if supported && media.is_some() && live_events.is_none() && !live_finished && !watching {
                            live_events = Some(LiveEvents::start(conn));
                        }
                    }
                    if opens_media && response["ok"] == true {
                        let common_clock = match response["capture_clock"].as_str() {
                            Some("common") => true,
                            Some("legacy") => false,
                            None if response["capture_clock"].is_null() => false,
                            _ => anyhow::bail!("unknown capture clock mode"),
                        };
                        crate::playing_display::check_video(&response, common_clock)?;
                        let session = response["session_id"].as_str().ok_or_else(||anyhow::anyhow!("missing stream generation"))?;
                        input_epoch = mss_transport::epoch_for_session(session)?;
                        // A viewer's media carries the screen's current epoch, which may be past its session id's.
                        if action["type"] == "watch" {
                            watching = true;
                            input_epoch = response["media_epoch"].as_u64().ok_or_else(||anyhow::anyhow!("missing media epoch"))?;
                        }
                        active_session = Some(session.to_owned());
                        let codec = crate::recovery::Codec::parse(response["video"]["codec"].as_str().unwrap_or("h264"));
                        let hdr = match &response["video"]["hdr"] {
                            Value::Null => false,
                            Value::Bool(hdr) => *hdr,
                            _ => anyhow::bail!("invalid HDR mode"),
                        };
                        anyhow::ensure!(!hdr || codec != crate::recovery::Codec::H264, "unsupported HDR codec");
                        let audio_codec = match &response["audio_codec"] {
                            Value::Null => mss_audio::AudioCodec::RawPcm,
                            value => serde_json::from_value::<mss_audio::AudioCodec>(value.clone())?,
                        };
                        let audio_delay = match &response["audio_delay_samples"] {
                            Value::Null => 0,
                            value => value.as_u64().ok_or_else(||anyhow::anyhow!("invalid audio delay metadata"))?.try_into()?,
                        };
                        let offer = response.as_object_mut().unwrap().remove("media_udp");
                        let mut options = receiver_options.unwrap();
                        options.delivery_reports |= offer.is_some();
                        options.drop_events = delivery_capabilities.is_some_and(|c| c.3);
                        let audio_channels = match &response["audio_channels"] {
                            Value::Null => 2,
                            value => value.as_u64().ok_or_else(||anyhow::anyhow!("invalid audio layout"))?.try_into()?,
                        };
                        // Audio off needs nothing here: no audio arrives and video never waits for it.
                        let (audio_frame_ms, _audio_off) = stream_audio(&response)?;
                        media = Some(ReceiverMedia::new(
                            input_epoch, common_clock, codec, audio_codec, audio_delay, options,
                        )?.with_audio_frame(audio_frame_ms).with_audio_channels(audio_channels)?);
                        if let Some(media) = &mut media {
                            media.demux.patch_sps = sps_patch && codec == crate::recovery::Codec::H264;
                        }
                        stop_tick.reset_immediately();
                        health_tick.reset_immediately();
                        if matrix_diagnostics && let Some(media) = &mut media {
                            media.matrix = Some(mss_transport::matrix_rx::MatrixRx::new(Instant::now()));
                        }
                        udp_media = None;
                        udp_setup.shutdown().await;
                        if let Some(offer) = offer {
                            udp_setup.spawn(connect_media_udp(conn.clone(), offer));
                        }
                        cpu_tasks.shutdown().await;
                        if matrix_diagnostics {
                            cpu_tasks.spawn(crate::cpu_diagnostics::report(client.clone()));
                        }
                        {
                            let mut events = client.events.lock().unwrap();
                            events.start_video(codec);
                            events.reset_stats();
                        }
                        feedback_sequence = None;
                        input_sequence = 0;
                        last_keyframe_request = None;
                        live_apply = tokio::task::JoinSet::new();
                        live_finished = false;
                        live_events = (live_capability == Some(true) && !watching).then(|| LiveEvents::start(conn));
                    }
                    if matches!(action["type"].as_str(),Some("close"|"disconnect")) && response["ok"]==true {
                        owns_session=false;
                        // Closing a game ends its attachment, not the library
                        // connection. Any in-flight health reply is now stale.
                        active_session=None;media_state=None;screen_role=None;
                        media=None;udp_media=None;feedback_sequence=None;
                        udp_setup.shutdown().await;
                        cpu_tasks.shutdown().await;
                        live_events=None;
                        live_finished=false;
                        live_apply=tokio::task::JoinSet::new();
                        client.input.lock().unwrap().take();
                        client.events.lock().unwrap().clear_media();
                    }
                    event(&client, 0, response.to_string().as_bytes());
                }
            }
            Some(Ok(socket)) = udp_setup.join_next(), if !udp_setup.is_empty() => {
                udp_media = socket;
            }
            packet = async { udp_media.as_ref().unwrap().recv_batch(&mut udp_batch).await }, if udp_media.is_some() => {
                match packet {
                    Ok(()) => {
                        if let Some(media) = &mut media {
                            // One clock read per batch: its packets arrived together.
                            let now = Instant::now();
                            for packet in udp_batch.payloads() {
                                media.udp = true;
                                media.receive(&client, packet, true, input_epoch, &mut feedback_sequence, now)?;
                            }
                        }
                    }
                    Err(_) => udp_media = None,
                }
            }
            packet = conn.read_datagram() => {
                let packet = packet?;
                if let Some(media) = &mut media {
                    let data = media.quic_sequence.receive(&packet);
                    // Feedback always comes over QUIC and has no media prefix.
                    if data.len() != packet.len() || matches!(data.get(4), Some(1 | 2 | 5)) {
                        media.udp = false;
                    }
                    media.receive(&client, data, false, input_epoch, &mut feedback_sequence, Instant::now())?;
                }
            }
        }
    }
    drop(live_events);
    drop(live_apply);
    drop(udp_setup);
    drop(udp_media);
    drop(cpu_tasks);
    // A close given right before the session was left is still in the queue.
    while normal_stop && let Ok(action) = rx.try_recv() {
        if action["type"] == "close" {
            client.close.ask(false);
        }
    }
    if normal_stop && client.close.asked() {
        crate::close_game::deliver(conn, &client.close).await;
    } else if normal_stop && owns_session && conn.close_reason().is_none() {
        // CONNECTION_CLOSE itself is not reliable. Start the host's grace using
        // an authenticated acknowledged control request while QUIC is still live.
        // Keep in-flight health alive until this finishes; resetting its control
        // stream first could make the host close before this request is handled.
        let _ = disconnect_owned_session(conn).await;
    }
    if let Some(task) = health {
        task.abort();
    }
    if let Some(task) = metrics {
        task.abort();
    }
    conn.close(0u32.into(), b"Android client stopped");
    // QUIC drains for multiple PTOs; a slow network must not retain this
    // attachment's native worker indefinitely after cancellation.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), endpoint.wait_idle()).await;
    Ok(())
}
/// The host's own figures (`GET /mygs/v1/host/metrics`) as a feature request on the session's
/// connection: one more stream on it, no new connection and no handshake.
async fn host_metrics(conn: mss_transport::quinn::Connection) -> anyhow::Result<Value> {
    let request = mss_transport::feature::FeatureRequest {
        request_id: 1,
        method: "GET".into(),
        path: "/mygs/v1/host/metrics".into(),
        body: None,
        if_none_match: None,
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let (mut send, mut recv) = conn.open_bi().await?;
        mss_transport::write_json(
            &mut send,
            &json!({"version":1,"action":{"type":"feature","request":request}}),
        )
        .await?;
        send.finish()?;
        let response = mss_transport::feature::read_response(&mut recv).await?;
        anyhow::ensure!(
            response.header.request_id == 1 && response.header.status == 200,
            "host metrics unavailable"
        );
        Ok(serde_json::from_slice(&response.body)?)
    })
    .await
    .map_err(|_| anyhow::anyhow!("host metrics timed out"))?
}
/// Best effort with a fixed retransmission budget. Failure falls back to normal
/// QUIC loss detection; it never turns Disconnect into an explicit game Close.
async fn disconnect_owned_session(conn: &mss_transport::quinn::Connection) -> bool {
    let request = json!({"version":1,"action":{"type":"disconnect"}});
    matches!(tokio::time::timeout(std::time::Duration::from_secs(2),mss_transport::request::<_,Value>(conn,&request)).await,Ok(Ok(reply)) if reply["ok"]==true)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_open(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    cert: JByteArray,
) -> jlong {
    let result = (|| -> anyhow::Result<u64> {
        let host: String = env.get_string(&host)?.into();
        let certificate = env.convert_byte_array(cert)?;
        anyhow::ensure!(
            certificate.len() <= 32768 && host.len() <= 256,
            "invalid host certificate or address size"
        );
        anyhow::ensure!(
            clients().lock().unwrap().len() < 8,
            "too many open receiver handles"
        );
        let address = host.parse()?;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands: tx,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        clients().lock().unwrap().insert(id, client.clone());
        // Named, as are its runtime workers (mygs-client-rt, which run the media loop), so the
        // per-thread CPU log tells them from the app's own threads.
        let spawned = std::thread::Builder::new()
            .name("myclient".into())
            .spawn(move || {
                let run = || -> anyhow::Result<()> {
                    raise_thread_priority(&client);
                    let starting = client.clone();
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(2)
                        .thread_name("mygs-client-rt")
                        .on_thread_start(move || raise_thread_priority(&starting))
                        .enable_all()
                        .build()?;
                    // Spawned, not run by block_on here: the worker that reads a socket's
                    // readiness then polls the media loop itself, with no unpark of this thread.
                    let running = client.clone();
                    let task = rt.spawn(async move {
                        run_client(address, &certificate, running, &mut rx).await
                    });
                    rt.block_on(task)?
                };
                if let Err(e) = run() {
                    failure(&client, &e)
                }
                client.close.over();
            });
        if let Err(error) = spawned {
            clients().lock().unwrap().remove(&id);
            return Err(error.into());
        }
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
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_command(
    mut env: JNIEnv,
    _class: JClass,
    id: jlong,
    json: JString,
) -> jboolean {
    let result = (|| -> anyhow::Result<bool> {
        let data: String = env.get_string(&json)?.into();
        if data.len() > 65536 {
            anyhow::bail!("command too large")
        }
        let mut action: Value = serde_json::from_str(&data)?;
        crate::playing_display::apply(&mut action)?;
        let client = clients().lock().unwrap().get(&(id as u64)).cloned();
        Ok(client.is_some_and(|c| {
            if action["type"] == "input" {
                *c.input.lock().unwrap() = Some(action);
                c.input_wake.notify_one();
                true
            } else {
                c.commands.try_send(action).is_ok()
            }
        }))
    })();
    u8::from(result.unwrap_or(false))
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_poll(
    env: JNIEnv,
    _class: JClass,
    id: jlong,
    pcm: JByteArray,
    timed_pcm: JByteArray,
    video: JByteBuffer,
    video_header: JByteArray,
    wait: jboolean,
) -> jbyteArray {
    let client = clients().lock().unwrap().get(&(id as u64)).cloned();
    let data = client.and_then(|client| client.events.poll(wait != 0));
    let Some(data) = data else {
        return std::ptr::null_mut();
    };
    if data[0] == 1 && !video.is_null() {
        let target = env
            .get_direct_buffer_address(&video)
            .ok()
            .zip(env.get_direct_buffer_capacity(&video).ok());
        let mut header = [0u8; 5];
        if let Some((address, capacity)) = target.filter(|(a, _)| !a.is_null()) {
            // SAFETY: the receiver owns this direct buffer and does not touch it during poll.
            let target = unsafe { std::slice::from_raw_parts_mut(address, capacity) };
            if crate::delivery::place_video(&data, target, &mut header) {
                // SAFETY: u8 and JNI's jbyte have identical sizes and alignment.
                let signed: &[i8] =
                    unsafe { std::slice::from_raw_parts(header.as_ptr().cast(), 5) };
                return env
                    .set_byte_array_region(&video_header, 0, signed)
                    .map_or(std::ptr::null_mut(), |()| video_header.into_raw());
            }
        }
    }
    // A normal 5 ms Opus packet decodes to 240 stereo S16 frames. Larger raw
    // chunks and the trimmed first packet keep the owned-array path.
    let reusable = match (data[0], data.len()) {
        (2, 961) => Some(pcm),
        (3, 969) => Some(timed_pcm),
        _ => None,
    };
    let array = if let Some(array) = reusable {
        // SAFETY: u8 and JNI's jbyte have identical sizes and alignment.
        let signed = unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), data.len()) };
        env.set_byte_array_region(&array, 0, signed).map(|()| array)
    } else {
        env.byte_array_from_slice(&data)
    };
    array.map_or(std::ptr::null_mut(), |array| array.into_raw())
}
/// Attaches or detaches the audio thread's lane; false when the handle is closed.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_audioLane(
    _env: JNIEnv,
    _class: JClass,
    id: jlong,
    attached: jboolean,
) -> jboolean {
    let client = clients().lock().unwrap().get(&(id as u64)).cloned();
    client.map_or(0, |client| {
        client.events.set_audio_lane(attached != 0);
        1
    })
}
/// The audio thread's own poll: the next audio event (tag 2 or 3) in a fresh array, waiting at
/// most `wait_ms`, so a worker blocked in the decoder does not hold audio back. `queued_ns` is the
/// audio the output holds and has not played yet, negative when it does not know.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_pollAudio(
    env: JNIEnv,
    _class: JClass,
    id: jlong,
    wait_ms: jlong,
    queued_ns: jlong,
) -> jbyteArray {
    let wait = Duration::from_millis(wait_ms.clamp(0, 1000) as u64);
    // At most a second: more is no output this receiver builds.
    let queued = u64::try_from(queued_ns)
        .ok()
        .map(|ns| Duration::from_nanos(ns.min(1_000_000_000)));
    let client = clients().lock().unwrap().get(&(id as u64)).cloned();
    let Some(client) = client else {
        // Closed: wait as an idle poll would, so the audio thread does not spin until it stops.
        std::thread::sleep(wait);
        return std::ptr::null_mut();
    };
    client
        .events
        .poll_audio(wait, queued)
        .and_then(|data| env.byte_array_from_slice(&data).ok())
        .map_or(std::ptr::null_mut(), |array| array.into_raw())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_wake(_env: JNIEnv, _class: JClass, id: jlong) {
    let client = clients().lock().unwrap().get(&(id as u64)).cloned();
    if let Some(client) = client {
        client.events.wake();
    }
}
/// Leaves the session with a close of the game: its media stops at once. Blocks until the host has
/// the close; false when it never got there. The handle stays open for `closeAnswer` and `close`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_closeGame(
    _env: JNIEnv,
    _class: JClass,
    id: jlong,
) -> jboolean {
    let client = clients().lock().unwrap().get(&(id as u64)).cloned();
    let received = client.is_some_and(|c| {
        c.close.ask(true);
        c.stop();
        c.events.wake();
        let _ = c.commands.try_send(json!({"type":"shutdown"}));
        c.close.wait_received()
    });
    received as jboolean
}
/// Blocks until the host answered the close it has: the game is down, or why not. Null without one.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_closeAnswer(
    env: JNIEnv,
    _class: JClass,
    id: jlong,
) -> jni::sys::jstring {
    let client = clients().lock().unwrap().get(&(id as u64)).cloned();
    client
        .and_then(|c| c.close.wait_answer())
        .and_then(|answer| env.new_string(answer).ok())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_close(
    _env: JNIEnv,
    _class: JClass,
    id: jlong,
) {
    let client = clients().lock().unwrap().remove(&(id as u64));
    if let Some(c) = client {
        c.stop();
        c.events.wake();
        let _ = c.commands.try_send(json!({"type":"shutdown"}));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_status_role_change_is_one_screen_role_event() {
        let mut last = None;
        let joined = serde_json::json!({"ok": true, "role": "joined"});
        assert_eq!(
            super::role_change(&joined, &mut last).unwrap()["role"],
            "joined"
        );
        assert!(super::role_change(&joined, &mut last).is_none());
        assert!(super::role_change(&serde_json::json!({"ok": true}), &mut last).is_none());
        assert!(super::role_change(&serde_json::json!({"role": "owner"}), &mut last).is_none());
        let lead = super::role_change(&serde_json::json!({"role": "lead"}), &mut last).unwrap();
        assert_eq!(lead["mygs_action"], "screen_role");
        assert_eq!(lead["role"], "lead");
    }
    #[test]
    fn only_audio_off_or_another_frame_length_needs_the_hosts_list() {
        assert!(!super::wants_audio_stream_fields(
            &json!({"capabilities":{"codecs":["h264"]}})
        ));
        assert!(super::wants_audio_stream_fields(
            &json!({"capabilities":{"audio":false}})
        ));
        assert!(super::wants_audio_stream_fields(
            &json!({"capabilities":{"audio_frame_ms":10}})
        ));
    }

    #[test]
    fn the_reply_says_the_audio_frame_and_off_only_when_not_today() {
        assert_eq!(super::stream_audio(&json!({})).unwrap(), (5, false));
        assert_eq!(
            super::stream_audio(&json!({"audio_frame_ms":10,"audio_off":true})).unwrap(),
            (10, true)
        );
        assert!(super::stream_audio(&json!({"audio_frame_ms":20})).is_err());
    }
    #[test]
    fn capture_timing_requires_the_hosts_v2_capability() {
        let v1 = json!({"server_capabilities":["frame-timing-v1"]});
        let v2 = json!({"server_capabilities":["frame-timing-v1","frame-timing-v2"]});
        let mut request = json!({"capabilities":{"fec":true}});
        for (status, expected_v2) in [(v1, None), (v2, Some(json!(true)))] {
            let delivery = super::delivery_capabilities_for(&status);
            mss_transport::set_frame_timing_fields(&mut request, delivery.5, delivery.11);
            assert_eq!(request["capabilities"]["frame_timing"], true);
            assert_eq!(
                request["capabilities"].get("frame_timing_v2"),
                expected_v2.as_ref()
            );
        }
    }

    #[test]
    fn hdr_metadata_is_asked_only_of_hosts_listing_it() {
        let old = serde_json::json!({"server_capabilities": ["stream-delivery-v2"]});
        assert_eq!(
            super::delivery_capabilities_for(&old),
            (
                true, false, false, false, false, false, false, false, false, false, false, false
            )
        );
        let new = serde_json::json!({"server_capabilities": ["hdr-metadata-v1"]});
        assert!(super::delivery_capabilities_for(&new).7);
        assert!(!super::delivery_capabilities_for(&new).8);
        assert_eq!(
            super::receiver_capabilities(false, false, false, None),
            serde_json::json!(["hdr-metadata-v1"])
        );
    }

    #[test]
    fn live_format_is_listed_only_to_hosts_that_list_it_and_events_may_carry_the_codec() {
        let new = serde_json::json!({"server_capabilities": ["hdr-metadata-v1", "live-format-v1"]});
        assert!(super::delivery_capabilities_for(&new).8);
        assert_eq!(
            super::receiver_capabilities(true, false, false, None),
            serde_json::json!(["hdr-metadata-v1", "live-format-v1"])
        );
        // Reference invalidation is listed only for a host that lists it.
        assert!(!super::delivery_capabilities_for(&new).9);
        let newest = serde_json::json!({"server_capabilities": ["ref-invalidate-v1"]});
        assert!(super::delivery_capabilities_for(&newest).9);
        assert_eq!(
            super::receiver_capabilities(false, true, false, None),
            serde_json::json!(["hdr-metadata-v1", "ref-invalidate-v1"])
        );
        // The screen's own entries follow the host's.
        assert_eq!(
            super::receiver_capabilities(
                false,
                false,
                false,
                Some(serde_json::json!(["chroma-444-hevc", 1]))
            ),
            serde_json::json!(["hdr-metadata-v1", "chroma-444-hevc"])
        );
        let old: super::SessionEvent = serde_json::from_value(serde_json::json!(
            {"type":"stream.format","epoch":4,"width":1280,"height":720,"fps":60}))
        .unwrap();
        assert!(matches!(
            old,
            super::SessionEvent::StreamFormat {
                codec: None,
                hdr: None,
                ..
            }
        ));
        let new: super::SessionEvent = serde_json::from_value(serde_json::json!(
            {"type":"stream.format","epoch":4,"width":1280,"height":720,"fps":60,"codec":"hevc","hdr":false}))
        .unwrap();
        assert!(
            matches!(new, super::SessionEvent::StreamFormat { codec: Some(ref c), hdr: Some(false), .. } if c == "hevc")
        );
    }
    #[test]
    fn capture_fallback_is_listed_only_to_hosts_that_list_it_and_its_status_reaches_the_app() {
        assert!(
            !super::delivery_capabilities_for(
                &serde_json::json!({"server_capabilities": ["live-format-v1"]})
            )
            .10
        );
        let host = serde_json::json!({"server_capabilities": ["capture-fallback-v1"]});
        assert!(super::delivery_capabilities_for(&host).10);
        assert_eq!(
            super::receiver_capabilities(false, false, true, None),
            serde_json::json!(["hdr-metadata-v1", "capture-fallback-v1"])
        );
        let waiting: super::SessionEvent =
            serde_json::from_value(serde_json::json!({"type":"capture.status","state":"waiting"}))
                .unwrap();
        assert!(
            matches!(waiting, super::SessionEvent::CaptureStatus { ref state, .. } if state == "waiting")
        );
        assert_eq!(
            super::capture_waiting_event(),
            serde_json::json!({"ok":true,"mygs_action":"capture_status","state":"waiting"})
        );
        assert!(
            serde_json::from_value::<super::SessionEvent>(serde_json::json!(
            {"type":"capture.status","state":"waiting","extra":1}))
            .is_err()
        );
    }
    #[test]
    fn resolution_status_reaches_the_app() {
        let seen: super::SessionEvent = serde_json::from_value(serde_json::json!(
            {"type":"resolution.status","mode":"settings","game":[3840,2160],"stream":[1920,1080],"ask":true}))
        .unwrap();
        let super::SessionEvent::ResolutionStatus {
            mode,
            game,
            stream,
            ask,
        } = seen
        else {
            panic!("not a resolution status")
        };
        assert_eq!(
            super::resolution_status_event(&mode, game, stream, ask),
            serde_json::json!({"ok":true,"mygs_action":"resolution_status","mode":"settings","game":[3840,2160],"stream":[1920,1080],"ask":true})
        );
        let unseen: super::SessionEvent = serde_json::from_value(serde_json::json!(
            {"type":"resolution.status","mode":"auto","game":null,"stream":[1280,720],"ask":false}))
        .unwrap();
        assert!(matches!(
            unseen,
            super::SessionEvent::ResolutionStatus {
                game: None,
                ask: false,
                ..
            }
        ));
    }
    #[test]
    fn request_recovery_asks_for_a_keyframe_on_the_first_epoch() {
        assert!(super::keyframe_due(
            true,
            3,
            3,
            true,
            None,
            std::time::Instant::now()
        ));
    }

    #[test]
    fn intra_refresh_reports_lost_frames_like_invalidate() {
        for (choice, invalidates) in [
            ("intra_refresh", true),
            ("invalidate", true),
            ("request", false),
        ] {
            let mut action = serde_json::json!({"loss_recovery": choice});
            let options = super::ReceiverOptions::take_from(&mut action);
            assert!(options.request_recovery, "{choice}");
            assert_eq!(options.ref_invalidation, invalidates, "{choice}");
        }
    }

    #[test]
    fn typed_text_goes_only_to_a_host_that_lists_it() {
        let action = serde_json::json!({"session_id":"s","state":{"keyboard_keys":[],"text":{"end":1,"chars":"a"}}});
        let old = super::input_packet(&action, 7, false, false);
        assert!(old["state"].get("text").is_none());
        assert_eq!(old["sequence"], 7);
        assert_eq!(
            super::input_packet(&action, 8, true, false)["state"]["text"]["chars"],
            "a"
        );
        assert!(!super::supports_text(
            &serde_json::json!({"server_capabilities":["session-live-v1"]})
        ));
        assert!(super::supports_text(
            &serde_json::json!({"server_capabilities":["text-input-v1"]})
        ));
    }

    #[test]
    fn slots_past_four_go_only_to_a_host_that_lists_input_v2() {
        let pad = |slot: u8| serde_json::json!({"slot":slot,"generation":1,"state":{"buttons":0}});
        let action =
            serde_json::json!({"session_id":"s","state":{"controllers":[pad(3),pad(4),pad(15)]}});
        let slots = |v: serde_json::Value| -> Vec<u64> {
            v["state"]["controllers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["slot"].as_u64().unwrap())
                .collect()
        };
        assert_eq!(slots(super::input_packet(&action, 1, false, false)), [3]);
        assert_eq!(
            slots(super::input_packet(&action, 2, false, true)),
            [3, 4, 15]
        );
    }

    #[test]
    fn hi_res_scroll_pointer_and_battery_go_only_to_a_host_that_lists_input_v2() {
        let action = serde_json::json!({"session_id":"s","state":{"mouse_scroll":[0,1],"scroll_total":[0,150],"pointer":[0.5,0.5],
            "controller":{"battery":{"percent":40,"charging":false}},
            "controllers":[{"slot":0,"generation":1,"state":{"buttons":1,"battery":{"percent":40,"charging":true}}}]}});
        let old = super::input_packet(&action, 1, true, false);
        assert!(
            old["state"].get("scroll_total").is_none() && old["state"].get("pointer").is_none()
        );
        assert_eq!(old["state"]["mouse_scroll"][1], 1);
        assert!(old["state"]["controller"].get("battery").is_none());
        assert!(
            old["state"]["controllers"][0]["state"]
                .get("battery")
                .is_none()
        );
        assert_eq!(old["state"]["controllers"][0]["state"]["buttons"], 1);
        let new = super::input_packet(&action, 2, true, true);
        assert_eq!(new["state"]["scroll_total"][1], 150);
        assert_eq!(
            new["state"]["controllers"][0]["state"]["battery"]["percent"],
            40
        );
        assert_eq!(new["state"]["pointer"][0], 0.5);
        assert!(super::lists(
            &serde_json::json!({"server_capabilities":["input-v2"]}),
            super::INPUT_V2_CAPABILITY
        ));
    }

    #[test]
    fn requests_stay_one_per_100ms_while_loss_persists() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        for ms in [0, 1, 99] {
            assert!(!super::keyframe_due(
                true,
                4,
                3,
                true,
                Some(now),
                now + Duration::from_millis(ms)
            ));
        }
        let next = now + Duration::from_millis(100);
        assert!(super::keyframe_due(true, 4, 3, true, Some(now), next));
        assert!(!super::keyframe_due(true, 4, 3, false, Some(now), next));
    }

    #[test]
    fn wait_recovery_never_asks_on_the_first_epoch() {
        let now = std::time::Instant::now();
        assert!(!super::keyframe_due(false, 3, 3, true, None, now));
        assert!(super::keyframe_due(false, 4, 3, true, None, now));
    }

    #[tokio::test]
    async fn udp_and_quic_share_video_order_and_reports_stay_on_quic() -> anyhow::Result<()> {
        use super::*;
        use mss_transport::{AccessUnitEncoder, DeliveryReport, ServerIdentity, UdpMediaServer};

        const SESSION: &str = "0000000000000003000000000000000000000000000000000000000000000000";
        const IDR: &[u8] = &[
            0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
        ];
        let identity = ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let udp = UdpMediaServer::bind(address.ip(), address.ip()).await?;
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::default(),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        let mut stream = json!({"type":"stream","playing_display":{
            "current":[1920,1080],"supported":[[1920,1080,60]]}});
        crate::playing_display::apply(&mut stream)?;
        client.commands.send(stream).await?;
        let mut worker = tokio::task::JoinSet::new();
        let receiver = client.clone();
        worker.spawn(async move {
            run_client(address, identity.certificate_der(), receiver, &mut rx).await
        });

        tokio::time::timeout(Duration::from_secs(5), async {
            let peer = crate::group::testing::accept(&server).await?;
            let (mut status_send, mut status_recv) = peer.accept_bi().await?;
            let status: Value = mss_transport::read_json(&mut status_recv).await?;
            assert_eq!(status["action"]["type"], "status");
            mss_transport::write_json(
                &mut status_send,
                &json!({"ok":true,
                "server_capabilities":[mss_transport::STREAM_DELIVERY_CAPABILITY,
                    mss_transport::HDR_METADATA_CAPABILITY]}),
            )
            .await?;
            status_send.finish()?;
            let (mut send, mut recv) = peer.accept_bi().await?;
            let request: Value = mss_transport::read_json(&mut recv).await?;
            let action = &request["action"];
            assert_eq!(action["capabilities"]["video_transport"], "udp");
            assert_eq!(action["capabilities"]["keyframe_requests"], true);
            assert_eq!(action["capabilities"]["adaptive_bitrate"], true);
            // Auto lists sealed media; a CPU without AES adds the ChaCha entry.
            assert_eq!(
                action["capabilities"]["receiver_capabilities"]
                    .as_array()
                    .unwrap()[..2],
                [
                    json!("hdr-metadata-v1"),
                    json!(mss_transport::MEDIA_AEAD_CAPABILITY)
                ]
            );
            assert!(action.get("late_window_ms").is_none());
            assert!(action.get("loss_recovery").is_none());
            let reply = json!({"ok":true,"running":"fixture","session_id":SESSION,
                "capture_clock":"common","video":{"width":1920,"height":1080,"fps":60,
                "codec":"h264","hdr":false,"container":"annex_b"}});
            let mut offer = reply.clone();
            offer["media_udp"] = json!({"port":udp.port(),"token":udp.token()});
            mss_transport::write_json(&mut send, &offer).await?;
            send.finish()?;
            assert!(udp.wait_for_client(Duration::from_secs(2)).await?.is_some());

            let (mut send, mut recv) = peer.accept_bi().await?;
            let status: Value = mss_transport::read_json(&mut recv).await?;
            assert_eq!(status["action"]["type"], "status");
            mss_transport::write_json(&mut send, &reply).await?;
            send.finish()?;

            let mut control = Reassembler::default();
            let frame = loop {
                if let Some(frame) = control.push(&peer.read_datagram().await?, Instant::now())? {
                    break frame;
                }
            };
            assert_eq!(frame.epoch, 3);
            assert_eq!(frame.payload, [mss_transport::CONTROL_KEYFRAME]);

            let mut encoder = AccessUnitEncoder::default();
            let mut packet = |ms: u64| -> anyhow::Result<_> {
                let pts_ns = ms * 1_000_000;
                let frame = encoder.encode(3, pts_ns, IDR)?.pop().unwrap();
                Ok(mss_transport::fragment_timed(
                    frame.kind,
                    3,
                    frame.frame_id,
                    pts_ns,
                    &frame.payload,
                    1100,
                )?
                .pop()
                .unwrap())
            };
            let first = packet(1)?;
            let late = packet(2)?;
            let third = packet(3)?;
            peer.send_datagram(first)?;
            udp.send(&third).await?;

            let mut pts = Vec::new();
            let mut attached = false;
            while pts.len() < 2 {
                let event = client.events.lock().unwrap().pop();
                match event.as_deref() {
                    Some([0, payload @ ..]) => {
                        let ack: Value = serde_json::from_slice(payload)?;
                        if ack["mygs_action"] == "stream" {
                            assert!(ack.get("media_udp").is_none());
                            attached = true;
                        }
                    }
                    Some([1, payload @ ..]) => {
                        assert!(attached);
                        pts.push(u64::from_be_bytes(payload[..8].try_into().unwrap()));
                    }
                    Some(_) => {}
                    None => tokio::time::sleep(Duration::from_millis(2)).await,
                }
            }
            assert_eq!(pts, [1000, 3000]);
            udp.send(&late).await?;

            loop {
                if let Some(frame) = control.push(&peer.read_datagram().await?, Instant::now())?
                    && let Some(report) = DeliveryReport::decode(&frame.payload)
                {
                    assert_eq!(frame.epoch, 3);
                    assert_eq!(report.udp_counts(), Some((2, 2)));
                    assert_eq!(report.video_bytes, (2 * IDR.len()) as u32);
                    assert_eq!(report.skipped_frames, 1);
                    assert_eq!(report.late_frames, 1);
                    assert!(report.received_bytes > (3 * IDR.len()) as u32);
                    break;
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        worker.shutdown().await;
        Ok(())
    }

    #[test]
    fn continued_close_reason_becomes_continued_event() {
        use mss_transport::quinn::{ApplicationClose, ConnectionError};

        let close = ConnectionError::ApplicationClosed(ApplicationClose {
            error_code: 0u32.into(),
            reason: b"continued on Phone".as_slice().into(),
        });
        let event = failure_event(&anyhow::Error::new(close).context("receiving stream"));
        assert_eq!(event["mygs_action"], "connection_error");
        assert_eq!(event["code"], "continued");
        assert_eq!(event["device"], "Phone");
    }

    #[test]
    fn a_revoked_device_gets_the_revoked_code_and_other_failures_do_not() {
        let revoked = failure_event(&anyhow::Error::from(mss_transport::Revoked));
        assert_eq!(revoked["code"], "revoked");
        assert_eq!(revoked["mygs_action"], "connection_error");
        assert_eq!(revoked["message"], "Access removed by the host");
        assert_eq!(revoked["end_reason"], "device-revoked");
        let other = failure_event(&anyhow::anyhow!("session setup failed"));
        assert!(other.get("code").is_none());
        assert_eq!(other["end_reason"], "connection-ended");
    }

    /// Every end the receiver can report names a known reason or a hand-over, so the app never
    /// words an end from the host's text.
    /// A read cut by the host's close reports the host's reason, not a failed stream.
    #[test]
    fn a_wrapped_read_error_takes_the_connections_close() {
        use mss_transport::quinn::{ApplicationClose, ConnectionError, ReadError, ReadExactError};
        let crashed = ConnectionError::ApplicationClosed(ApplicationClose {
            error_code: 7u32.into(),
            reason: b"game ended".to_vec().into(),
        });
        let read = || {
            anyhow::Error::new(ReadExactError::ReadError(ReadError::ConnectionLost(
                crashed.clone(),
            )))
            .context("Could not read session event")
        };
        let event = failure_event(&closed_error(Some(crashed.clone()), read()));
        assert_eq!(event["end_reason"], "game-crashed");
        assert!(event.get("code").is_none());
        // Still open: the error is what it is.
        assert_eq!(
            failure_event(&closed_error(None, read()))["end_reason"],
            "connection-ended"
        );
        // A hand-over and a lost link win the same way; a revocation stays first.
        let continued = ConnectionError::ApplicationClosed(ApplicationClose {
            error_code: 0u32.into(),
            reason: b"continued on Phone".to_vec().into(),
        });
        assert_eq!(
            failure_event(&closed_error(Some(continued), read()))["code"],
            "continued"
        );
        assert_eq!(
            failure_event(&closed_error(Some(ConnectionError::TimedOut), read()))["end_reason"],
            "network-lost"
        );
        let revoked = anyhow::Error::from(mss_transport::Revoked);
        assert_eq!(
            failure_event(&closed_error(Some(crashed), revoked))["end_reason"],
            "device-revoked"
        );
    }

    #[test]
    fn every_end_event_carries_a_typed_end() {
        use mss_transport::CloseReason;
        use mss_transport::quinn::{ApplicationClose, ConnectionError};
        let closed = |code: u32, text: &[u8]| {
            ConnectionError::ApplicationClosed(ApplicationClose {
                error_code: code.into(),
                reason: text.to_vec().into(),
            })
        };
        let known = |event: &Value| {
            let id = event["end_reason"].clone();
            serde_json::from_value::<CloseReason>(id).is_ok() || event["code"] == "continued"
        };
        // Every end with no typed reason from the host is connection-ended.
        let ended = "connection-ended";
        let failures = [
            (anyhow::Error::new(closed(0, b"connection ended")), ended),
            (anyhow::Error::new(closed(0, b"viewing ended")), ended),
            (anyhow::Error::new(closed(13, b"viewing ended")), ended),
            (
                anyhow::Error::new(closed(2, b"viewing ended")),
                "stream-failed",
            ),
            (anyhow::Error::new(closed(9999, b"later")), ended),
            (anyhow::Error::new(closed(0, b"continued on Phone")), ""),
            (anyhow::Error::new(ConnectionError::LocallyClosed), ended),
            (
                anyhow::Error::new(ConnectionError::TimedOut),
                "network-lost",
            ),
            (anyhow::Error::new(ConnectionError::Reset), "network-lost"),
            (anyhow::Error::new(ConnectionError::VersionMismatch), ended),
            (anyhow::Error::new(ConnectionError::CidsExhausted), ended),
            (anyhow::anyhow!("host status timed out"), ended),
            (
                anyhow::Error::from(mss_transport::Revoked),
                "device-revoked",
            ),
            (anyhow::anyhow!("session setup failed"), ended),
            (anyhow::anyhow!("invalid HDR mode"), ended),
        ];
        for (e, expected) in &failures {
            let event = failure_event(e);
            assert_eq!(event["mygs_action"], "connection_error");
            assert!(known(&event), "{e:#}: {event}");
            if expected.is_empty() {
                assert_eq!(event["code"], "continued");
            } else {
                assert_eq!(event["end_reason"], *expected, "{e:#}");
            }
            assert_eq!(event["message"], e.to_string());
        }
        for (reply, expected) in [
            (json!({"ok":false,"message":"no"}), ended),
            (
                json!({"ok":true,"running":null,"media_state":"failed"}),
                ended,
            ),
            (
                json!({"ok":true,"running":null,"session_error":"encoder stopped"}),
                ended,
            ),
            (
                json!({"ok":true,"running":null,"session_error":"x","session_end":{"session_id":"s1","reason":"store-failed"}}),
                "store-failed",
            ),
            (
                json!({"ok":true,"running":"g","session_id":"s2"}),
                "game-ended",
            ),
            (json!({"ok":true,"running":null}), "game-ended"),
        ] {
            let reason = status_end_reason(&reply, Some("s1"));
            let event = session_ended(End::Reason(reason), "x");
            assert!(known(&event), "{reply}");
            assert_eq!(event["end_reason"], expected, "{reply}");
        }
        assert_eq!(
            session_ended(End::Continued(None), "x")["code"],
            "continued"
        );
    }

    /// Guard: an end event built anywhere but [`end_event`] could leave without a reason.
    #[test]
    fn end_events_are_built_only_by_end_event() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let source: String = std::fs::read_to_string(&path)
                .unwrap()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            for action in ["connection_error", "session_ended"] {
                for built in [
                    format!("\"mygs_action\":\"{action}\""),
                    format!("json!(\"{action}\")"),
                ] {
                    assert!(!source.contains(&built), "{}: {built}", path.display());
                }
                let named = format!("end_event(\"{action}\"");
                assert!(
                    source.matches(&named).count() <= 1,
                    "{}: {named}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn a_silent_link_is_network_lost_and_a_host_close_keeps_its_reason() {
        use mss_transport::quinn::{ApplicationClose, ConnectionError};
        let lost = failure_event(&anyhow::Error::new(ConnectionError::TimedOut));
        assert_eq!(lost["end_reason"], "network-lost");
        let ended = failure_event(&anyhow::Error::new(ConnectionError::ApplicationClosed(
            ApplicationClose {
                error_code: 1u32.into(),
                reason: b"game ended".as_slice().into(),
            },
        )));
        assert_eq!(ended["end_reason"], "game-ended");
    }

    use super::*;
    /// The media loop runs on a worker and may not return Pending for a long run of UDP
    /// batches: a press must still leave at once, not wait in that worker's LIFO slot.
    #[test]
    fn input_leaves_while_the_media_loop_keeps_its_worker_busy() -> anyhow::Result<()> {
        use mss_transport::{ServerIdentity, bind_server};
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        rt.block_on(async {
            let identity = ServerIdentity::generate()?;
            let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
            let address = server.local_addr()?;
            let accepted = tokio::spawn(async move {
                let connection = server.accept().await.unwrap().await.unwrap();
                connection.read_datagram().await.unwrap();
                Instant::now()
            });
            let (_endpoint, conn) =
                mss_transport::connect(address, identity.certificate_der()).await?;
            let (commands, _receiver) = tokio::sync::mpsc::channel(1);
            let client = Arc::new(Client {
                stopped: AtomicBool::new(false),
                commands,
                input: Mutex::new(Some(json!({"type":"button","button":"a","down":true}))),
                input_wake: tokio::sync::Notify::new(),
                events: Default::default(),
                microphone: Default::default(),
                close: Default::default(),
            });
            let busy_until = tokio::spawn(async move {
                send_input(&client, &conn, &mut 0, false, false)
                    .await
                    .unwrap();
                // Stands in for a loop that keeps finding ready batches: no Pending.
                std::thread::sleep(Duration::from_millis(400));
                (Instant::now(), conn)
            })
            .await?
            .0;
            let received = tokio::time::timeout(Duration::from_secs(3), accepted).await??;
            anyhow::ensure!(
                received < busy_until,
                "input waited for the busy media loop"
            );
            Ok(())
        })
    }
    #[tokio::test]
    async fn native_worker_stream_reply_audio_and_input_use_pinned_connection() -> anyhow::Result<()>
    {
        use mss_transport::{ServerIdentity, read_json, write_json};
        let identity = ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let (input_tx, input_rx) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            let connection = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let request: Value = read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "stream");
            write_json(&mut send,&json!({"ok":true,"message":"streaming","session_id":"000000000000002a000000000000000000000000000000000000000000000000","running":"fixture","games":[]})).await.unwrap();
            send.finish().unwrap();
            for packet in
                mss_transport::fragment_epoch(MediaKind::Audio, 41, 0, &[99; 16], 1100).unwrap()
            {
                connection.send_datagram(packet).unwrap();
            }
            let mut fec = mss_transport::FecEncoder::default();
            for id in 0..4 {
                for frame in fec
                    .push(mss_transport::MediaFrame {
                        kind: MediaKind::Audio,
                        epoch: 42,
                        pts_ns: None,
                        frame_id: id,
                        payload: vec![11 + id as u8; 16],
                    })
                    .unwrap()
                {
                    if frame.kind == MediaKind::Audio && frame.frame_id == 2 {
                        continue;
                    }
                    for packet in mss_transport::fragment_epoch(
                        frame.kind,
                        frame.epoch,
                        frame.frame_id,
                        &frame.payload,
                        1100,
                    )
                    .unwrap()
                    {
                        connection.send_datagram(packet).unwrap();
                    }
                }
            }
            let mut reassembly = Reassembler::default();
            loop {
                let packet = connection.read_datagram().await.unwrap();
                if let Some(frame) = reassembly.push(&packet, Instant::now()).unwrap() {
                    let input: Value = serde_json::from_slice(&frame.payload).unwrap();
                    assert_eq!(
                        input["session_id"],
                        "000000000000002a000000000000000000000000000000000000000000000000"
                    );
                    assert_eq!(input["sequence"], 1);
                    input_tx.send(()).unwrap();
                    break;
                }
            }
            connection.closed().await;
        });
        let (commands, mut receiver) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        let worker_client = client.clone();
        let certificate = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move {
            run_client(address, &certificate, worker_client, &mut receiver).await
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let mut got_audio = std::collections::BTreeSet::new();
        let mut got_reply = false;
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while got_audio.len() != 4 || !got_reply {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 2 {
                        assert!((11..=14).contains(&event[1]));
                        assert!(event[1..].iter().all(|b| *b == event[1]));
                        got_audio.insert(event[1]);
                    }
                    if event[0] == 0 {
                        let reply: Value = serde_json::from_slice(&event[1..]).unwrap();
                        if reply["mygs_action"] == "stream" {
                            assert_eq!(
                                reply["session_id"],
                                "000000000000002a000000000000000000000000000000000000000000000000"
                            );
                            got_reply = true
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await?;
        *client.input.lock().unwrap() = Some(
            json!({"type":"input","session_id":"000000000000002a000000000000000000000000000000000000000000000000","state":{}}),
        );
        tokio::time::timeout(std::time::Duration::from_secs(3), input_rx).await??;
        client.stop();
        tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        tokio::time::timeout(std::time::Duration::from_secs(3), serving).await??;
        Ok(())
    }
}

#[cfg(test)]
mod health_tests {
    use super::*;
    #[tokio::test]
    async fn ended_game_is_detected_while_quic_peer_remains_alive() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let connection = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "stream");
            mss_transport::write_json(&mut send,&json!({"ok":true,"running":"fixture","session_id":"000000000000002a000000000000000000000000000000000000000000000000"})).await.unwrap();
            send.finish().unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "status");
            mss_transport::write_json(
                &mut send,
                &json!({"ok":true,"running":null,"session_error":"fixture encoder stopped"}),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            // Deliberately keep transport alive: receiver must learn game end from status.
            connection.closed().await;
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let certificate = identity.certificate_der().to_vec();
        let c = client.clone();
        let begin = Instant::now();
        let worker =
            tokio::spawn(async move { run_client(address, &certificate, c, &mut rx).await });
        tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        assert!(begin.elapsed() < std::time::Duration::from_secs(3));
        let mut terminal = false;
        while let Some(event) = client.events.lock().unwrap().pop() {
            if event[0] == 0 {
                let value: Value = serde_json::from_slice(&event[1..])?;
                if value["mygs_action"] == "session_ended" {
                    assert!(
                        value["message"]
                            .as_str()
                            .unwrap()
                            .contains("fixture encoder stopped")
                    );
                    terminal = true
                }
            }
        }
        assert!(terminal, "session end must be observable to playback UI");
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
}

/// One 20 ms frame of mono 48 kHz PCM from this device's microphone.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_microphone(
    env: JNIEnv,
    _class: JClass,
    id: jlong,
    pcm: jni::objects::JShortArray,
) {
    let mut frame = vec![0i16; mss_audio::MIC_FRAME_SAMPLES];
    if env.get_array_length(&pcm).ok() != Some(frame.len() as i32)
        || env.get_short_array_region(&pcm, 0, &mut frame).is_err()
    {
        return;
    }
    if let Some(client) = clients().lock().unwrap().get(&(id as u64)).cloned()
        && client.microphone.push(frame)
    {
        client.input_wake.notify_one();
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_clearFeedback(
    _env: JNIEnv,
    _class: JClass,
    id: jlong,
) {
    if let Some(client) = clients().lock().unwrap().get(&(id as u64)).cloned() {
        client.events.lock().unwrap().clear_feedback();
    }
}

#[cfg(test)]
mod opus_tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn live_format_android_reports_invalid_event() -> anyhow::Result<()> {
        let reply = live_format_android_terminal_reply(Some(
            json!({"type":"stream.format","epoch":4,"width":2560,"height":1440}),
        ))
        .await?;
        assert_eq!(reply["mygs_action"], "connection_error");
        assert_eq!(reply["ok"], false);
        assert!(reply["message"].as_str().unwrap().contains("session event"));
        Ok(())
    }

    #[test]
    fn a_status_end_names_how_this_session_ended_only() {
        use mss_transport::CloseReason;
        let ended =
            |end: Value| json!({"ok":true,"running":null,"session_id":null,"session_end":end});
        let crashed = ended(json!({"session_id":"s1","reason":"game-crashed"}));
        assert_eq!(
            status_end_reason(&crashed, Some("s1")),
            CloseReason::GameCrashed
        );
        // Another session's end, an old host and a code this build does not know: Game ended.
        assert_eq!(
            status_end_reason(&crashed, Some("s2")),
            CloseReason::GameEnded
        );
        assert_eq!(
            status_end_reason(&ended(Value::Null), Some("s1")),
            CloseReason::GameEnded
        );
        let later = ended(json!({"session_id":"s1","reason":"later-reason"}));
        assert_eq!(
            status_end_reason(&later, Some("s1")),
            CloseReason::GameEnded
        );
        // A host error still takes the host's word for this session, else connection-ended.
        let mut failed = crashed.clone();
        failed["session_error"] = json!("encoder stopped");
        assert_eq!(
            status_end_reason(&failed, Some("s1")),
            CloseReason::GameCrashed
        );
        assert_eq!(
            status_end_reason(&failed, Some("s2")),
            CloseReason::ConnectionEnded
        );
    }

    /// The host builds a virtual pad for as long as it takes: here until it has seen the input
    /// sent meanwhile. Replies come back one for each arrival, in order.
    #[tokio::test]
    async fn input_goes_on_while_the_host_builds_a_pad() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let mut serving = tokio::task::JoinSet::new();
        serving.spawn(async move {
            let peer = crate::group::testing::accept(&server).await?;
            let running = json!({"ok":true,"running":"fixture",
                "session_id":"0000000000000003000000000000000000000000000000000000000000000000",
                "server_capabilities":[]});
            let mut order = Vec::new();
            let building = Arc::new(AtomicBool::new(false));
            let mut answers = tokio::task::JoinSet::new();
            while let Ok((mut send, mut recv)) = peer.accept_bi().await {
                let request: Value = mss_transport::read_json(&mut recv).await?;
                let kind = request["action"]["type"].as_str().unwrap_or("").to_owned();
                let mut reply = running.clone();
                if kind != "status" {
                    order.push(kind.clone());
                }
                anyhow::ensure!(
                    kind != "status" || !building.load(Ordering::Relaxed),
                    "a status waits behind the pad"
                );
                let peer = peer.clone();
                let building = building.clone();
                let arrival = order.len();
                answers.spawn(async move {
                    if kind == "controllers" {
                        // More than what was already on its way when this arrived.
                        let input = tokio::time::timeout(Duration::from_secs(2), async {
                            for _ in 0..20 {
                                peer.read_datagram().await?;
                            }
                            anyhow::Ok(())
                        })
                        .await;
                        // Longer than the pace of the regular status.
                        building.store(true, Ordering::Relaxed);
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                        building.store(false, Ordering::Relaxed);
                        reply = json!({"ok":true,"arrival":arrival,
                            "input_meanwhile":matches!(input, Ok(Ok(())))});
                    }
                    mss_transport::write_json(&mut send, &reply).await?;
                    send.finish()?;
                    anyhow::Ok(())
                });
            }
            Ok::<_, anyhow::Error>(order)
        });

        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        for action in ["stream", "controllers", "controllers"] {
            client.commands.send(json!({"type":action})).await?;
        }
        let worker_client = client.clone();
        let mut worker = tokio::task::JoinSet::new();
        worker.spawn(async move {
            run_client(address, identity.certificate_der(), worker_client, &mut rx).await
        });
        let mut replies = Vec::new();
        tokio::time::timeout(Duration::from_secs(8), async {
            while replies.len() < 4 {
                // The first player keeps playing.
                *client.input.lock().unwrap() =
                    Some(json!({"type":"input","session_id":"s","state":{"buttons":1}}));
                client.input_wake.notify_one();
                let packet = client.events.lock().unwrap().pop();
                if let Some(packet) = packet.filter(|packet| packet[0] == 0) {
                    let reply: Value = serde_json::from_slice(&packet[1..]).unwrap();
                    if ["stream", "controllers", "close"]
                        .iter()
                        .any(|action| reply["mygs_action"] == *action)
                    {
                        replies.push(reply);
                        if replies.len() == 3 {
                            client.commands.send(json!({"type":"close"})).await.unwrap();
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await?;
        let actions: Vec<_> = replies.iter().map(|r| r["mygs_action"].clone()).collect();
        assert_eq!(actions, ["stream", "controllers", "controllers", "close"]);
        assert_eq!(
            (&replies[1]["arrival"], &replies[2]["arrival"]),
            (&json!(2), &json!(3))
        );
        assert_eq!(replies[1]["input_meanwhile"], true);
        assert_eq!(replies[2]["input_meanwhile"], true);
        client.stopped.store(true, Ordering::Relaxed);
        client.input_wake.notify_one();
        tokio::time::timeout(Duration::from_secs(5), worker.join_next())
            .await?
            .unwrap()??;
        Ok(())
    }

    #[tokio::test]
    async fn live_format_android_clean_finish_reports_session_ended() -> anyhow::Result<()> {
        let reply = live_format_android_terminal_reply(None).await?;
        assert_eq!(reply["mygs_action"], "session_ended");
        assert_eq!(
            reply["message"],
            "Game ended. Reconnect to browse or start another game."
        );
        Ok(())
    }

    #[tokio::test]
    async fn live_format_android_clean_finish_is_not_resubscribed_by_status() -> anyhow::Result<()>
    {
        use std::sync::atomic::AtomicUsize;

        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let subscriptions = Arc::new(AtomicUsize::new(0));
        let host_subscriptions = subscriptions.clone();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let mut serving = tokio::task::JoinSet::new();
        serving.spawn(async move {
            let peer = crate::group::testing::accept(&server).await?;
            let running = json!({"ok":true,"running":"fixture",
                "session_id":"0000000000000003000000000000000000000000000000000000000000000000",
                "server_capabilities":["session-live-v1"]});
            let ended = json!({"ok":true});
            let message = "No game is running in this session";
            let refusal = json!({
                "ok": false, "message": message, "games": [], "running": null, "session_id": null,
                "error": {"category": "conflict", "code": "not-playing", "message": message},
            });
            let mut finish_tx = Some(finish_tx);
            let mut finished_at: Option<Instant> = None;
            while let Ok((mut send, mut recv)) = peer.accept_bi().await {
                let request: Value = mss_transport::read_json(&mut recv).await?;
                let reply = match request["action"]["type"].as_str() {
                    Some("stream") => &running,
                    Some("status") => {
                        if finished_at.is_none_or(|at| at.elapsed() < Duration::from_millis(300)) {
                            &running
                        } else {
                            &ended
                        }
                    }
                    Some("session_events") => {
                        if host_subscriptions.fetch_add(1, Ordering::Relaxed) == 0 {
                            mss_transport::write_json(&mut send, &json!({"ok":true})).await?;
                            send.finish()?;
                            finished_at = Some(Instant::now());
                            finish_tx.take().unwrap().send(()).unwrap();
                            continue;
                        }
                        &refusal
                    }
                    _ => anyhow::bail!("unexpected fixture request"),
                };
                mss_transport::write_json(&mut send, reply).await?;
                send.finish()?;
            }
            Ok::<_, anyhow::Error>(())
        });

        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let worker_client = client.clone();
        let mut worker = tokio::task::JoinSet::new();
        worker.spawn(async move {
            run_client(address, identity.certificate_der(), worker_client, &mut rx).await
        });
        tokio::time::timeout(Duration::from_secs(2), finish_rx).await??;
        // Let the receiver consume the FIN while status still advertises the running session.
        tokio::time::sleep(Duration::from_millis(20)).await;
        client.commands.send(json!({"type":"status"})).await?;
        let mut saw_running_status = false;
        let terminal = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let packet = client.events.lock().unwrap().pop();
                if let Some(packet) = packet.filter(|packet| packet[0] == 0) {
                    let reply: Value = serde_json::from_slice(&packet[1..]).unwrap();
                    match reply["mygs_action"].as_str() {
                        Some("status") => saw_running_status = reply["running"] == "fixture",
                        Some("connection_error" | "session_ended") => return reply,
                        _ => {}
                    }
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await?;
        tokio::time::timeout(Duration::from_secs(2), worker.join_next())
            .await?
            .unwrap()??;
        tokio::time::timeout(Duration::from_secs(2), serving.join_next())
            .await?
            .unwrap()??;
        assert!(
            saw_running_status,
            "app status must arrive in the running window"
        );
        assert_eq!(subscriptions.load(Ordering::Relaxed), 1);
        assert_eq!(terminal["mygs_action"], "session_ended");
        Ok(())
    }

    async fn live_format_android_terminal_reply(event: Option<Value>) -> anyhow::Result<Value> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let mut serving = tokio::task::JoinSet::new();
        serving.spawn(async move {
            let peer = crate::group::testing::accept(&server).await?;
            let reply = json!({"ok":true,"running":"fixture",
                "session_id":"0000000000000003000000000000000000000000000000000000000000000000",
                "server_capabilities":["session-live-v1"]});
            let mut subscription_finished = false;
            let mut running = true;
            while let Ok((mut send, mut recv)) = peer.accept_bi().await {
                let request: Value = mss_transport::read_json(&mut recv).await?;
                match request["action"]["type"].as_str() {
                    Some("stream") => mss_transport::write_json(&mut send, &reply).await?,
                    Some("status") => {
                        if running {
                            mss_transport::write_json(&mut send, &reply).await?;
                        } else {
                            mss_transport::write_json(&mut send, &json!({"ok":true})).await?;
                        }
                        // Give the receiver a health interval to process the finish.
                        running = !subscription_finished;
                    }
                    Some("session_events") => {
                        mss_transport::write_json(&mut send, &json!({"ok":true})).await?;
                        if let Some(event) = &event {
                            mss_transport::write_event_json(&mut send, event).await?;
                        } else {
                            subscription_finished = true;
                        }
                    }
                    _ => anyhow::bail!("unexpected fixture request"),
                }
                send.finish()?;
            }
            Ok::<_, anyhow::Error>(())
        });

        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let worker_client = client.clone();
        let mut worker = tokio::task::JoinSet::new();
        worker.spawn(async move {
            run_client(address, identity.certificate_der(), worker_client, &mut rx).await
        });
        let reply = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let packet = client.events.lock().unwrap().pop();
                if let Some(packet) = packet.filter(|packet| packet[0] == 0) {
                    let reply: Value = serde_json::from_slice(&packet[1..]).unwrap();
                    if matches!(
                        reply["mygs_action"].as_str(),
                        Some("connection_error" | "session_ended")
                    ) {
                        return reply;
                    }
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await?;
        tokio::time::timeout(Duration::from_secs(2), worker.join_next())
            .await?
            .unwrap()??;
        Ok(reply)
    }

    #[tokio::test]
    async fn live_format_android_fences_old_media_and_orders_control_before_new_video()
    -> anyhow::Result<()> {
        const SESSION: &str = "0000000000000003000000000000000000000000000000000000000000000000";
        const IDR: &[u8] = &[
            0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
        ];
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let (old_seen, read_old) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = peer.accept_bi().await?;
            let stream: Value = mss_transport::read_json(&mut recv).await?;
            assert_eq!(stream["action"]["type"], "stream");
            let stream_reply = json!({"ok":true,"running":"fixture","session_id":SESSION,
                "capture_clock":"common","video":{"width":1920,"height":1080,"fps":60,
                "codec":"h264","hdr":false,"container":"annex_b"}});
            mss_transport::write_json(&mut send, &stream_reply).await?;
            send.finish()?;
            let (mut send, mut recv) = peer.accept_bi().await?;
            let status: Value = mss_transport::read_json(&mut recv).await?;
            assert_eq!(status["action"]["type"], "status");
            assert!(status.get("credential").is_none());
            let mut status_reply = stream_reply;
            status_reply["server_capabilities"] = json!(["session-live-v1"]);
            mss_transport::write_json(&mut send, &status_reply).await?;
            send.finish()?;
            let (mut events, mut recv) = peer.accept_bi().await?;
            let subscribe: Value = mss_transport::read_json(&mut recv).await?;
            assert_eq!(subscribe["action"]["type"], "session_events");
            assert!(subscribe.get("credential").is_none());
            mss_transport::write_json(&mut events, &json!({"ok":true})).await?;
            let send_video =
                |units: &mut mss_transport::AccessUnitEncoder, epoch, pts| -> anyhow::Result<()> {
                    for frame in units.encode(epoch, pts, IDR)? {
                        for part in mss_transport::fragment_timed(
                            frame.kind,
                            epoch,
                            frame.frame_id,
                            pts,
                            &frame.payload,
                            1100,
                        )? {
                            peer.send_datagram(part)?;
                        }
                    }
                    Ok(())
                };
            let mut old = mss_transport::AccessUnitEncoder::default();
            send_video(&mut old, 3, 5_000_000)?;
            read_old.await?;
            let (mut apply_reply, mut recv) = peer.accept_bi().await?;
            let apply: Value = mss_transport::read_json(&mut recv).await?;
            assert!(apply.get("credential").is_none());
            assert_eq!(
                apply["action"],
                json!({"type":"session.settings.apply","values":{"display.fps":30}})
            );
            let mut assembly = Reassembler::default();
            let input: Value = loop {
                if let Some(frame) = assembly.push(&peer.read_datagram().await?, Instant::now())?
                    && frame.kind == MediaKind::Input
                {
                    break serde_json::from_slice(&frame.payload)?;
                }
            };
            assert_eq!(input["session_id"], SESSION);
            assert_eq!(input["sequence"], 1);
            mss_transport::write_event_json(
                &mut events,
                &json!({
                    "type":"stream.format","epoch":4,"width":2560,"height":1440,"fps":30
                }),
            )
            .await?;
            let (mut keyframe, mut input_after) = (false, false);
            while !(keyframe && input_after) {
                if let Some(frame) = assembly.push(&peer.read_datagram().await?, Instant::now())? {
                    match frame.kind {
                        MediaKind::Control => {
                            assert_eq!(frame.epoch, 4);
                            assert_eq!(frame.payload, [1]);
                            keyframe = true;
                        }
                        MediaKind::Input => {
                            let input: Value = serde_json::from_slice(&frame.payload)?;
                            assert_eq!(input["session_id"], SESSION);
                            assert_eq!(input["sequence"], 2);
                            input_after = true;
                        }
                        _ => {}
                    }
                }
            }
            send_video(&mut old, 3, 6_000_000)?;
            send_video(
                &mut mss_transport::AccessUnitEncoder::default(),
                4,
                1_000_000,
            )?;
            mss_transport::write_json(
                &mut apply_reply,
                &json!({
                    "ok":true,"settings":{"applied":{"display.fps":30},"values":{},"refused":{}}
                }),
            )
            .await?;
            apply_reply.finish()?;
            let (mut send, mut recv) = peer.accept_bi().await?;
            let disconnect: Value = mss_transport::read_json(&mut recv).await?;
            assert_eq!(disconnect["action"]["type"], "disconnect");
            mss_transport::write_json(&mut send, &json!({"ok":true})).await?;
            send.finish()?;
            peer.closed().await;
            Ok::<_, anyhow::Error>(())
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let worker_client = client.clone();
        let worker = tokio::spawn(async move {
            run_client(address, identity.certificate_der(), worker_client, &mut rx).await
        });
        let pop = || async {
            loop {
                if let Some(event) = client.events.lock().unwrap().pop() {
                    return event;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        let send_input = || {
            *client.input.lock().unwrap() = Some(json!({"session_id":SESSION,"state":{}}));
            client.input_wake.notify_one();
        };
        let checked = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let event = pop().await;
                if event[0] == 1 {
                    assert_eq!(u64::from_be_bytes(event[1..9].try_into().unwrap()), 5000);
                    break;
                }
            }
            send_input();
            client
                .commands
                .send(json!({"type":"session.settings.apply","values":{"display.fps":30}}))
                .await?;
            old_seen.send(()).unwrap();
            let (mut changed, mut new_video, mut apply_completed) = (false, false, false);
            while !(new_video && apply_completed) {
                let event = pop().await;
                if event[0] == 0 {
                    let reply: Value = serde_json::from_slice(&event[1..]).unwrap();
                    if reply["mygs_action"] == LIVE_APPLY {
                        assert!(changed, "input must continue while live apply is in flight");
                        assert_eq!(reply["ok"], true);
                        assert_eq!(reply["settings"]["applied"]["display.fps"], 30);
                        apply_completed = true;
                    } else {
                        assert_eq!(
                            reply,
                            json!({"mygs_action":"stream_format","ok":true,
                            "epoch":4,"width":2560,"height":1440,"fps":30})
                        );
                        changed = true;
                        send_input();
                    }
                } else if event[0] == 1 {
                    assert!(changed, "format must precede any new video");
                    assert!(!new_video, "old video reached playback after the format");
                    assert_eq!(u64::from_be_bytes(event[1..9].try_into().unwrap()), 1000);
                    assert_eq!(&event[9..], IDR);
                    new_video = true;
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await;
        if checked.is_err() {
            worker.abort();
            serving.abort();
            anyhow::bail!("Android did not deliver the live format and new epoch");
        }
        checked??;
        client.stop();
        tokio::time::timeout(Duration::from_secs(3), worker).await???;
        tokio::time::timeout(Duration::from_secs(1), serving).await???;
        Ok(())
    }

    #[tokio::test]
    async fn native_worker_decodes_negotiated_opus_and_conceals_one_missing_packet()
    -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let connection = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let _: Value = mss_transport::read_json(&mut recv).await.unwrap();
            mss_transport::write_json(&mut send,&json!({"ok":true,"running":"fixture","session_id":"000000000000002a000000000000000000000000000000000000000000000000","audio_codec":"opus","capture_clock":"common","video":{"container":"annex_b"}})).await.unwrap();
            send.finish().unwrap();
            let mut fec = mss_transport::FecEncoder::default();
            for shard in mss_transport::AccessUnitEncoder::default()
                .encode(
                    42,
                    5_000_000,
                    &[
                        0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
                    ],
                )
                .unwrap()
            {
                for frame in fec.push(shard).unwrap() {
                    for p in mss_transport::fragment_timed(
                        frame.kind,
                        frame.epoch,
                        frame.frame_id,
                        frame.pts_ns.unwrap(),
                        &frame.payload,
                        1100,
                    )
                    .unwrap()
                    {
                        connection.send_datagram(p).unwrap();
                    }
                }
            }
            for frame in fec.flush().unwrap() {
                for p in mss_transport::fragment_timed(
                    frame.kind,
                    frame.epoch,
                    frame.frame_id,
                    frame.pts_ns.unwrap(),
                    &frame.payload,
                    1100,
                )
                .unwrap()
                {
                    connection.send_datagram(p).unwrap();
                }
            }
            let mut encode = mss_audio::OpusEncoder::new().unwrap();
            for id in 0..3 {
                let pcm = (0..mss_audio::FRAME_SAMPLES)
                    .map(|n| {
                        ((id as usize * 240 + n / 2) as f32 * std::f32::consts::TAU * 440.0
                            / 48000.0)
                            .sin()
                            * 0.5
                    })
                    .collect::<Vec<_>>();
                let payload = encode.encode_float(&pcm).unwrap();
                if id == 1 {
                    continue;
                }
                for packet in mss_transport::fragment_timed(
                    MediaKind::Audio,
                    42,
                    id,
                    10_000_000 + id * 5_000_000,
                    &payload,
                    1100,
                )
                .unwrap()
                {
                    connection.send_datagram(packet).unwrap();
                }
            }
            connection.closed().await;
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let certificate = identity.certificate_der().to_vec();
        let c = client.clone();
        let worker =
            tokio::spawn(async move { run_client(address, &certificate, c, &mut rx).await });
        let mut frames = Vec::new();
        let mut video = false;
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while frames.len() < 3 || !video {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 1 {
                        assert_eq!(u64::from_be_bytes(event[1..9].try_into().unwrap()), 5000);
                        assert!(event[9..].ends_with(&[
                            0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65,
                            0xb8
                        ]));
                        video = true;
                    }
                    if event[0] == 3 {
                        assert_eq!(event.len(), mss_audio::FRAME_BYTES + 9);
                        frames.push(event)
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await
            }
        })
        .await?;
        assert!(
            frames
                .iter()
                .any(|frame| frame[9..].iter().any(|b| *b != 0))
        );
        assert_eq!(
            frames
                .iter()
                .map(|f| u64::from_be_bytes(f[1..9].try_into().unwrap()))
                .collect::<Vec<_>>(),
            [10_000_000, 15_000_000, 20_000_000]
        );
        client.stop();
        tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
}

#[cfg(test)]
mod starting_tests {
    use super::*;
    #[tokio::test]
    async fn legitimate_starting_session_survives_eight_seconds_without_media() -> anyhow::Result<()>
    {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let connection = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let _: Value = mss_transport::read_json(&mut recv).await.unwrap();
            mss_transport::write_json(&mut send,&json!({"ok":true,"running":"fixture","session_id":"000000000000002a000000000000000000000000000000000000000000000000","media_state":"starting"})).await.unwrap();
            send.finish().unwrap();
            for i in 0..9 {
                let (mut send, mut recv) = connection.accept_bi().await.unwrap();
                let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
                assert_eq!(request["action"]["type"], "status");
                mss_transport::write_json(&mut send,&json!({"ok":true,"running":"fixture","session_id":"000000000000002a000000000000000000000000000000000000000000000000","media_state":if i<8{"starting"}else{"streaming"}})).await.unwrap();
                send.finish().unwrap();
            }
            connection.closed().await;
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let certificate = identity.certificate_der().to_vec();
        let c = client.clone();
        let begin = Instant::now();
        let worker =
            tokio::spawn(async move { run_client(address, &certificate, c, &mut rx).await });
        tokio::time::timeout(std::time::Duration::from_secs(12), async {
            loop {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 0 {
                        let value: Value = serde_json::from_slice(&event[1..]).unwrap();
                        assert_ne!(value["mygs_action"], "connection_error");
                        if value["mygs_action"] == "media_state"
                            && value["media_state"] == "streaming"
                        {
                            return;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await
            }
        })
        .await?;
        assert!(begin.elapsed() >= std::time::Duration::from_secs(7));
        client.stop();
        tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
}

#[cfg(test)]
async fn acknowledge_stop_fixture(
    peer: &mss_transport::quinn::Connection,
    session: &str,
) -> anyhow::Result<()> {
    while let Ok((mut send, mut recv)) = peer.accept_bi().await {
        let request: Value = mss_transport::read_json(&mut recv).await?;
        let kind = request["action"]["type"].as_str();
        anyhow::ensure!(
            matches!(kind, Some("status" | "disconnect")),
            "unexpected fixture teardown action"
        );
        mss_transport::write_json(
            &mut send,
            &json!({"ok":true,"running":"fixture","session_id":session,"media_state":"streaming"}),
        )
        .await?;
        send.finish()?;
        if kind == Some("disconnect") {
            peer.closed().await;
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod lifecycle_regression_tests {
    use super::*;
    async fn fixture(replaced: bool, slow_handshake: bool) -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let server_address = server.local_addr()?;
        let proxy = if slow_handshake {
            let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
            let address = socket.local_addr()?;
            let task = tokio::spawn(async move {
                let mut client = None;
                let mut buffer = [0; 65536];
                loop {
                    let (count, from) = socket.recv_from(&mut buffer).await.unwrap();
                    let target = if from == server_address {
                        client.unwrap()
                    } else {
                        client = Some(from);
                        server_address
                    };
                    // One fixed bounded buffer; delay actual encrypted UDP traffic,
                    // not just application acceptance after the TLS handshake.
                    tokio::time::sleep(std::time::Duration::from_millis(125)).await;
                    let _ = socket.send_to(&buffer[..count], target).await;
                }
            });
            Some((address, task))
        } else {
            None
        };
        let address = proxy
            .as_ref()
            .map(|(address, _)| *address)
            .unwrap_or(server_address);
        let session = "a".repeat(64);
        let expected = session.clone();
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let _: Value = mss_transport::read_json(&mut recv).await.unwrap();
            mss_transport::write_json(&mut send, &json!({"ok":true,"running":"fixture","session_id":session,"media_state":"starting"})).await.unwrap();
            send.finish().unwrap();
            if replaced {
                let (mut send, mut recv) = peer.accept_bi().await.unwrap();
                let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
                assert_eq!(request["action"]["type"], "status");
                mss_transport::write_json(&mut send, &json!({"ok":true,"running":"fixture","session_id":"b".repeat(64),"media_state":"streaming"})).await.unwrap();
                send.finish().unwrap();
            }
            acknowledge_stop_fixture(&peer, &"a".repeat(64))
                .await
                .unwrap();
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let cert = identity.certificate_der().to_vec();
        let c = client.clone();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        if slow_handshake {
            tokio::time::timeout(std::time::Duration::from_secs(6), async {
                loop {
                    while let Some(event) = client.events.lock().unwrap().pop() {
                        if event[0] == 0 {
                            let value: Value = serde_json::from_slice(&event[1..]).unwrap();
                            if value["mygs_action"] == "stream" {
                                assert_eq!(value["session_id"], expected);
                                return;
                            }
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await?;
            client.stop();
            tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        } else {
            tokio::time::timeout(std::time::Duration::from_secs(2), worker).await???;
            let mut ended = false;
            while let Some(event) = client.events.lock().unwrap().pop() {
                if event[0] == 0 {
                    let value: Value = serde_json::from_slice(&event[1..])?;
                    if value["mygs_action"] == "session_ended" {
                        assert!(
                            value["message"]
                                .as_str()
                                .unwrap()
                                .contains("Continued on another device")
                        );
                        assert_eq!(value["code"], "continued");
                        ended = true;
                    }
                }
            }
            assert!(ended, "superseded stream must release the old receiver");
        }
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        if let Some((_, task)) = proxy {
            task.abort();
        }
        Ok(())
    }
    #[tokio::test]
    async fn replaced_attachment_is_detected_while_game_and_connection_remain_alive()
    -> anyhow::Result<()> {
        fixture(true, false).await
    }
    #[tokio::test]
    async fn cancellation_has_bounded_drain_even_after_slow_handshake() -> anyhow::Result<()> {
        fixture(false, true).await
    }
}

#[cfg(test)]
mod in_flight_health_tests {
    use super::*;
    #[tokio::test]
    async fn old_health_reply_cannot_end_a_new_attachment() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let (pending, pending_rx) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let _: Value = mss_transport::read_json(&mut recv).await.unwrap();
            mss_transport::write_json(&mut send,&json!({"ok":true,"running":"fixture","session_id":"a".repeat(64),"media_state":"starting"})).await.unwrap();
            send.finish().unwrap();
            let (mut old_send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "status");
            pending.send(()).unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "stream");
            mss_transport::write_json(&mut send,&json!({"ok":true,"running":"fixture","session_id":"b".repeat(64),"media_state":"starting"})).await.unwrap();
            send.finish().unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            mss_transport::write_json(
                &mut old_send,
                &json!({"ok":false,"running":null,"session_error":"old attachment failed"}),
            )
            .await
            .unwrap();
            old_send.finish().unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let _: Value = mss_transport::read_json(&mut recv).await.unwrap();
            mss_transport::write_json(&mut send,&json!({"ok":true,"running":"fixture","session_id":"b".repeat(64),"media_state":"streaming"})).await.unwrap();
            send.finish().unwrap();
            acknowledge_stop_fixture(&peer, &"b".repeat(64))
                .await
                .unwrap();
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let c = client.clone();
        let cert = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        tokio::time::timeout(std::time::Duration::from_secs(2), pending_rx).await??;
        client.commands.send(json!({"type":"stream"})).await?;
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 0 {
                        let value: Value = serde_json::from_slice(&event[1..]).unwrap();
                        assert_ne!(value["mygs_action"], "session_ended");
                        assert_ne!(value["mygs_action"], "connection_error");
                        if value["mygs_action"] == "media_state"
                            && value["media_state"] == "streaming"
                        {
                            return;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await?;
        client.stop();
        tokio::time::timeout(std::time::Duration::from_secs(2), worker).await???;
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
    #[tokio::test]
    async fn cancellation_during_tls_setup_does_not_wait_for_connect_timeout() -> anyhow::Result<()>
    {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        // A valid pinned host exists but its application has not accepted TLS.
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        let c = client.clone();
        let cert = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        let _incoming = server.accept().await.unwrap();
        client.stop();
        tokio::time::timeout(std::time::Duration::from_millis(300), worker).await???;
        Ok(())
    }
}

#[cfg(test)]
mod close_library_tests {
    use super::*;
    #[tokio::test]
    async fn closing_game_clears_health_lease_but_keeps_library_connection() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let (pending, pending_rx) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let _: Value = mss_transport::read_json(&mut recv).await.unwrap();
            mss_transport::write_json(
                &mut send,
                &json!({"ok":true,"running":"fixture","session_id":"a".repeat(64)}),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            let (mut old_send, mut recv) = peer.accept_bi().await.unwrap();
            let action: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(action["action"]["type"], "status");
            pending.send(()).unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let action: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(action["action"]["type"], "close");
            mss_transport::write_json(
                &mut send,
                &json!({"ok":true,"running":null,"session_id":null}),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            mss_transport::write_json(
                &mut old_send,
                &json!({"ok":true,"running":null,"session_id":null}),
            )
            .await
            .unwrap();
            old_send.finish().unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let action: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(action["action"]["type"], "list");
            mss_transport::write_json(
                &mut send,
                &json!({"ok":true,"running":null,"games":[{"id":"fixture","name":"Fixture"}]}),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            peer.closed().await;
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"stream"})).await?;
        let c = client.clone();
        let cert = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        tokio::time::timeout(std::time::Duration::from_secs(2), pending_rx).await??;
        client.commands.send(json!({"type":"close"})).await?;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        client.commands.send(json!({"type":"list"})).await?;
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 0 {
                        let value: Value = serde_json::from_slice(&event[1..]).unwrap();
                        assert_ne!(value["mygs_action"], "session_ended");
                        assert_ne!(value["mygs_action"], "connection_error");
                        if value["mygs_action"] == "list" {
                            assert_eq!(value["games"][0]["id"], "fixture");
                            return;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await?;
        client.stop();
        tokio::time::timeout(std::time::Duration::from_secs(2), worker).await???;
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
}

#[cfg(test)]
mod reliable_disconnect_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    #[tokio::test]
    async fn normal_launch_only_stop_acknowledges_disconnect_despite_lost_udp() -> anyhow::Result<()>
    {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let server_address = server.local_addr()?;
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let address = udp.local_addr()?;
        let drop_next = Arc::new(AtomicUsize::new(0));
        let drop_count = Arc::new(AtomicUsize::new(0));
        let pending = drop_next.clone();
        let drops = drop_count.clone();
        let proxy = tokio::spawn(async move {
            let mut buffer = [0; 65536];
            let mut client = None;
            loop {
                let (size, from) = udp.recv_from(&mut buffer).await.unwrap();
                let target = if from == server_address {
                    client.unwrap()
                } else {
                    client = Some(from);
                    if pending
                        .compare_exchange(1, 0, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                    {
                        drops.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    server_address
                };
                let _ = udp.send_to(&buffer[..size], target).await;
            }
        });
        let (acknowledged, ack_rx) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await.unwrap();
            // The launch asks first what the host lists; this one names its stages.
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "status");
            mss_transport::write_json(
                &mut send,
                &json!({"ok":true,"server_capabilities":[LAUNCH_STAGES_CAPABILITY,
                    mss_transport::LAUNCH_UPDATE_PROGRESS_CAPABILITY]}),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "launch");
            assert_eq!(request["action"]["preparation_progress"], true);
            assert_eq!(request["action"]["preparation_stages"], true);
            assert_eq!(request["action"]["update_progress"], true);
            // A store update's progress while preparing.
            mss_transport::write_json(
                &mut send,
                &json!({"mygs_launch_progress":2,"phase":"preparing",
                    "stages":["checking","signing_in","starting_game","playing"],
                    "stage":"checking","note":null,"progress":0.5}),
            )
            .await
            .unwrap();
            for (phase, stage, note) in [
                ("preparing", "signing_in", json!("repeat")),
                ("starting", "starting_game", Value::Null),
                // Starting game turned slow: the host says startup again.
                ("starting", "starting_game", json!("slow")),
            ] {
                mss_transport::write_json(
                    &mut send,
                    &json!({"mygs_launch_progress":2,"phase":phase,
                        "stages":["checking","signing_in","starting_game","playing"],
                        "stage":stage,"note":note}),
                )
                .await
                .unwrap();
            }
            mss_transport::write_json(
                &mut send,
                &json!({"ok":true,"running":"fixture","session_id":"a".repeat(64)}),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            let accepted = peer.accept_bi().await;
            let Ok((mut send, mut recv)) = accepted else {
                let _ = acknowledged.send(false);
                return;
            };
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert!(request.get("credential").is_none());
            assert_eq!(request["action"]["type"], "disconnect");
            mss_transport::write_json(&mut send, &json!({"ok":true,"running":"fixture"}))
                .await
                .unwrap();
            send.finish().unwrap();
            let _ = acknowledged.send(true);
            peer.closed().await;
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client
            .commands
            .send(json!({"type":"launch","game":"fixture"}))
            .await?;
        let c = client.clone();
        let cert = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        let mut phases = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 0 {
                        let response: Value = serde_json::from_slice(&event[1..]).unwrap();
                        if response["mygs_action"] == "launch_progress" {
                            assert_eq!(response["stages"].as_array().unwrap().len(), 4);
                            phases.push((
                                response["phase"].as_str().unwrap().to_owned(),
                                response["stage"].as_str().unwrap().to_owned(),
                                response["note"].clone(),
                            ));
                        }
                        if response["mygs_action"] == "launch" {
                            return;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await?;
        assert_eq!(
            phases,
            [
                ("preparing".to_owned(), "checking".to_owned(), Value::Null),
                (
                    "preparing".to_owned(),
                    "signing_in".to_owned(),
                    json!("repeat")
                ),
                (
                    "starting".to_owned(),
                    "starting_game".to_owned(),
                    Value::Null
                ),
                (
                    "starting".to_owned(),
                    "starting_game".to_owned(),
                    json!("slow")
                ),
            ]
        );
        drop_next.store(1, Ordering::Relaxed);
        client.stop();
        let got_ack = tokio::time::timeout(std::time::Duration::from_secs(3), ack_rx).await??;
        assert!(
            got_ack,
            "normal stop must receive authenticated Disconnect before closing QUIC"
        );
        tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        assert!(
            drop_count.load(Ordering::Relaxed) > 0,
            "fixture must actually drop encrypted UDP"
        );
        proxy.abort();
        Ok(())
    }
}

#[cfg(test)]
mod disconnect_budget_tests {
    use super::*;
    #[tokio::test]
    async fn missing_disconnect_ack_is_bounded_and_never_becomes_game_close() -> anyhow::Result<()>
    {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await.unwrap();
            // A host that lists no stage frames is never sent the field it would refuse.
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "status");
            mss_transport::write_json(&mut send, &json!({"ok":true}))
                .await
                .unwrap();
            send.finish().unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "launch");
            assert!(request["action"].get("preparation_stages").is_none());
            mss_transport::write_json(
                &mut send,
                &json!({"ok":true,"running":"fixture","session_id":"a".repeat(64)}),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            let (_send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "disconnect");
            // A temporarily stalled host receives Disconnect but never replies.
            peer.closed().await;
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client
            .commands
            .send(json!({"type":"launch","game":"fixture"}))
            .await?;
        let c = client.clone();
        let cert = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 0
                        && serde_json::from_slice::<Value>(&event[1..]).unwrap()["mygs_action"]
                            == "launch"
                    {
                        return;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await?;
        let started = Instant::now();
        client.stop();
        tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        assert!(started.elapsed() >= std::time::Duration::from_millis(1800));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(2800),
            "whole worker must honor2s ACK+500ms drain budget"
        );
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
    #[tokio::test]
    async fn a_joined_screen_promoted_to_lead_takes_live_settings_and_owns_the_session()
    -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<String>();
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await?;
            let session = "0000000000000003000000000000000000000000000000000000000000000000";
            while let Ok((mut send, mut recv)) = peer.accept_bi().await {
                let request: Value = mss_transport::read_json(&mut recv).await?;
                let kind = request["action"]["type"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let reply = match kind.as_str() {
                    "watch" => {
                        json!({"ok":true,"running":"fixture","session_id":session,"media_epoch":3})
                    }
                    // The host promoted this screen: the lead left.
                    "status" => json!({"ok":true,"running":"fixture","session_id":session,
                        "role":"lead","server_capabilities":["session-live-v1"]}),
                    "session_events" | "disconnect" => json!({"ok":true}),
                    _ => anyhow::bail!("unexpected fixture request"),
                };
                mss_transport::write_json(&mut send, &reply).await?;
                if kind != "session_events" {
                    send.finish()?;
                }
                seen_tx.send(kind).ok();
            }
            Ok::<_, anyhow::Error>(())
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"watch"})).await?;
        let c = client.clone();
        let cert = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        async fn wait_for(
            seen: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
            want: &str,
        ) -> bool {
            let found = async {
                while let Some(kind) = seen.recv().await {
                    if kind == want {
                        return true;
                    }
                }
                false
            };
            tokio::time::timeout(std::time::Duration::from_secs(3), found)
                .await
                .unwrap_or(false)
        }
        assert!(
            wait_for(&mut seen, "session_events").await,
            "a promoted screen subscribes to live settings"
        );
        client.stop();
        assert!(
            wait_for(&mut seen, "disconnect").await,
            "a promoted screen's stop starts the host's grace"
        );
        tokio::time::timeout(std::time::Duration::from_secs(3), worker).await???;
        serving.abort();
        Ok(())
    }

    #[tokio::test]
    async fn library_only_connection_has_no_owned_session_to_disconnect() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = peer.accept_bi().await.unwrap();
            let request: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert_eq!(request["action"]["type"], "list");
            mss_transport::write_json(&mut send, &json!({"ok":true,"running":null,"games":[]}))
                .await
                .unwrap();
            send.finish().unwrap();
            assert!(
                peer.accept_bi().await.is_err(),
                "library-only stop must not claim a game session"
            );
        });
        let (commands, mut rx) = tokio::sync::mpsc::channel(8);
        let client = Arc::new(Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        });
        client.commands.send(json!({"type":"list"})).await?;
        let c = client.clone();
        let cert = identity.certificate_der().to_vec();
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                while let Some(event) = client.events.lock().unwrap().pop() {
                    if event[0] == 0
                        && serde_json::from_slice::<Value>(&event[1..]).unwrap()["mygs_action"]
                            == "list"
                    {
                        return;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await?;
        client.stop();
        tokio::time::timeout(std::time::Duration::from_secs(1), worker).await???;
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
}

#[cfg(test)]
mod video_integrity_tests {
    use super::*;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    fn decode_hashes(bytes: &[u8]) -> Vec<String> {
        let mut child = Command::new("ffmpeg")
            .args([
                "-v", "error", "-f", "h264", "-i", "pipe:0", "-f", "framemd5", "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let bytes = bytes.to_vec();
        let writer = std::thread::spawn(move || stdin.write_all(&bytes).unwrap());
        let output = child.wait_with_output().unwrap();
        writer.join().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| line.rsplit(',').next().unwrap().trim().to_owned())
            .collect()
    }

    #[test]
    fn encoded_reference_loss_recovers_only_at_idr_with_exact_decoded_pixels() {
        let encoded = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=60",
                "-frames:v",
                "120",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-g",
                "30",
                "-bf",
                "0",
                "-x264-params",
                "aud=1:scenecut=0:repeat-headers=1",
                "-f",
                "h264",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(encoded.status.success());
        let bytes = encoded.stdout;
        let starts = bytes
            .windows(5)
            .enumerate()
            .filter_map(|(i, w)| (w[..4] == [0, 0, 0, 1] && w[4] & 31 == 9).then_some(i))
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 120);
        let units = starts
            .iter()
            .enumerate()
            .map(|(i, &start)| {
                bytes[start..starts.get(i + 1).copied().unwrap_or(bytes.len())].to_vec()
            })
            .collect::<Vec<_>>();
        let baseline = decode_hashes(&bytes);
        assert_eq!(baseline.len(), 120);
        let (commands, _) = tokio::sync::mpsc::channel(8);
        let client = Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        };
        let mut order = crate::delivery::OrderedMedia::new(VIDEO_WINDOW, VIDEO_FRAMES);
        let mut demux = crate::demux::TsDemux::new();
        let now = Instant::now();
        let mut delivered = Vec::new();
        let mut pts = Vec::new();
        for (id, unit) in units.iter().enumerate() {
            if id == 5 {
                continue;
            }
            let time = now + VIDEO_WINDOW * id as u32;
            for delivery in order.push(
                mss_transport::MediaFrame {
                    kind: MediaKind::Video,
                    epoch: 42,
                    pts_ns: Some(1_000_000_000 + id as u64 * 1_000_000),
                    frame_id: id as u64,
                    payload: unit.clone(),
                },
                time,
            ) {
                deliver_video(&client, &mut demux, delivery, true, false);
            }
            for delivery in order.drain(time + VIDEO_WINDOW) {
                deliver_video(&client, &mut demux, delivery, true, false);
            }
            while let Some(event) = client.events.lock().unwrap().pop() {
                if event[0] == 1 {
                    pts.push(
                        (u64::from_be_bytes(event[1..9].try_into().unwrap()) - 1_000_000) / 1000,
                    );
                    delivered.extend_from_slice(&event[9..]);
                }
            }
        }
        let actual = decode_hashes(&delivered);
        assert_eq!(actual.len(), pts.len());
        for (hash, &id) in actual.iter().zip(&pts) {
            assert_eq!(
                hash, &baseline[id as usize],
                "reference corruption at source AU {id}"
            );
        }
        assert_eq!(
            pts,
            (0..5).chain(30..120).collect::<Vec<_>>(),
            "dependent frames must be withheld until the next IDR"
        );

        // Stall the JNI consumer past the real 24-AU queue bound, then keep
        // audio/control/feedback busy while recovering. No threshold changes.
        client.events.lock().unwrap().clear_media();
        delivered.clear();
        pts.clear();
        let mut resets = 0;
        for (id, unit) in units.iter().enumerate() {
            let mut packet = (1_000_000u64 + id as u64 * 1000).to_be_bytes().to_vec();
            packet.extend(unit);
            let mut q = client.events.lock().unwrap();
            q.push(1, &packet).unwrap();
            for _ in 0..200 {
                q.push(3, &[0; 968]).unwrap();
            }
            q.push(0, b"critical-ack").unwrap();
            q.push(4, b"{}").unwrap();
            assert_eq!(q.pop().unwrap(), b"\0critical-ack");
            assert_eq!(q.pop().unwrap()[0], 4);
            if id < 25 {
                continue;
            }
            while let Some(event) = q.pop() {
                match event[0] {
                    5 => resets += 1,
                    1 => {
                        pts.push(
                            (u64::from_be_bytes(event[1..9].try_into().unwrap()) - 1_000_000)
                                / 1000,
                        );
                        delivered.extend_from_slice(&event[9..]);
                    }
                    _ => (),
                }
            }
        }
        assert_eq!(resets, 1);
        assert_eq!(pts, (30..120).collect::<Vec<_>>());
        let actual = decode_hashes(&delivered);
        assert_eq!(actual.len(), pts.len());
        for (hash, &id) in actual.iter().zip(&pts) {
            assert_eq!(
                hash, &baseline[id as usize],
                "queue recovery corruption at AU {id}"
            );
        }
        let metrics = client.events.lock().unwrap().metrics();
        assert_eq!(metrics["video_queue_dropped"], 24);
        assert!(metrics["audio_queue_dropped"].as_u64().unwrap() > 0);
        assert_eq!(metrics["video_recoveries"], 2);
        assert_eq!(metrics["video_gated"], 6);
        println!(
            "decoded integrity: transport=95 exact frames, native queue pressure=90 exact frames; metrics={metrics}"
        );
    }
}

// One-use cancellation handles are registered before admission, so Close can cancel
// both connection establishment and a pending feature response. No registry lock
// is held across transport IO. The fixed registry cap bounds stalled callers.
pub(crate) struct FeatureCall {
    stopped: AtomicBool,
    claimed: AtomicBool,
    wake: tokio::sync::Notify,
    started: Instant,
    /// The `MygsFeatureClient` whose shared connection carries the call; `None` connects for this call only.
    pool: Option<u64>,
}
impl FeatureCall {
    pub(crate) fn pooled(pool: Option<u64>) -> Self {
        Self {
            stopped: AtomicBool::new(false),
            claimed: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
            started: Instant::now(),
            pool,
        }
    }
    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    fn claim(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.stopped.load(Ordering::Acquire), "feature cancelled");
        anyhow::ensure!(
            !self.claimed.swap(true, Ordering::AcqRel),
            "feature handle already used"
        );
        Ok(())
    }
    pub(crate) fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake.notify_one();
    }
    async fn cancelled(&self) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        self.wake.notified().await;
    }
}
static FEATURE_CALLS: OnceLock<Mutex<HashMap<u64, Arc<FeatureCall>>>> = OnceLock::new();
fn feature_calls() -> &'static Mutex<HashMap<u64, Arc<FeatureCall>>> {
    FEATURE_CALLS.get_or_init(Mutex::default)
}
fn register_feature(pool: Option<u64>) -> anyhow::Result<u64> {
    let mut calls = feature_calls().lock().unwrap();
    anyhow::ensure!(calls.len() < 64, "too many pending feature calls");
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    calls.insert(id, Arc::new(FeatureCall::pooled(pool)));
    Ok(id)
}
fn cancel_feature(id: u64) {
    if let Some(call) = feature_calls().lock().unwrap().remove(&id) {
        call.cancel();
    }
}
// Enforce the host limit even for callers using Native.feature directly. The
// Kotlin SDK provides cancellable waiting; raw JNI rejects excess admission.
type FeatureHostKey = (std::net::SocketAddr, Vec<u8>);
static FEATURE_HOSTS: OnceLock<Mutex<HashMap<FeatureHostKey, usize>>> = OnceLock::new();
struct FeatureHostPermit(FeatureHostKey);
impl FeatureHostPermit {
    fn acquire(address: std::net::SocketAddr, cert: &[u8]) -> anyhow::Result<Self> {
        let key = (address, cert.to_vec());
        let mut hosts = FEATURE_HOSTS.get_or_init(Mutex::default).lock().unwrap();
        let count = hosts.entry(key.clone()).or_default();
        anyhow::ensure!(
            *count < mss_transport::feature::MAX_FEATURE_IN_FLIGHT,
            "host feature limit reached"
        );
        *count += 1;
        Ok(Self(key))
    }
}
impl Drop for FeatureHostPermit {
    fn drop(&mut self) {
        let mut hosts = FEATURE_HOSTS.get().unwrap().lock().unwrap();
        if let Some(count) = hosts.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                hosts.remove(&self.0);
            }
        }
    }
}
struct FeatureConnection(
    mss_transport::quinn::Endpoint,
    mss_transport::quinn::Connection,
);
impl Drop for FeatureConnection {
    fn drop(&mut self) {
        self.1.close(0u32.into(), b"feature finished");
        self.0.close(0u32.into(), b"feature finished");
    }
}
pub(crate) async fn feature_roundtrip(
    address: std::net::SocketAddr,
    certificate: &[u8],
    request: mss_transport::feature::FeatureRequest,
    call: Arc<FeatureCall>,
) -> anyhow::Result<mss_transport::feature::FeatureResponse> {
    request.validate()?;
    let _permit = FeatureHostPermit::acquire(address, certificate)?;
    let deadline = tokio::time::Instant::from_std(call.started + request.deadline());
    let request_id = request.request_id;
    tokio::select! {
        biased;
        _=call.cancelled()=>anyhow::bail!("feature cancelled"),
        result=tokio::time::timeout_at(deadline,async {
            let mut one_shot=None;
            let (mut send,mut recv)=match call.pool {
                Some(pool)=>crate::feature_pool::open(pool,address,certificate,&call).await?,
                None=>{
                    let (endpoint,connection)=crate::group::connect(address,certificate).await?;
                    one_shot.insert(FeatureConnection(endpoint,connection)).1.open_bi().await?
                }
            };
            let envelope=json!({"version":1,"action":{"type":"feature","request":request}});
            mss_transport::write_json(&mut send,&envelope).await?;send.finish()?;
            let response=mss_transport::feature::read_response(&mut recv).await?;
            anyhow::ensure!(response.header.request_id==request_id,"feature request ID mismatch");
            Ok(response)
        })=>result.map_err(|_|anyhow::anyhow!("feature timed out"))?,
    }
}
fn jni_feature_call(
    env: &mut JNIEnv,
    id: u64,
    host: JString,
    cert: JByteArray,
    request: JString,
) -> anyhow::Result<jbyteArray> {
    let call = feature_calls()
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("feature cancelled or unknown handle"))?;
    call.claim()?;
    let host: String = env.get_string(&host)?.into();
    anyhow::ensure!(
        env.get_array_length(&cert)? <= 32768 && host.len() <= 256,
        "invalid host certificate or address size"
    );
    let certificate = env.convert_byte_array(cert)?;
    let request: String = env.get_string(&request)?.into();
    anyhow::ensure!(request.len() <= 65536, "feature request too large");
    let request = serde_json::from_str(&request)?;
    crate::feature_pool::remember_vm(env);
    let response = crate::feature_pool::runtime()?.block_on(feature_roundtrip(
        host.parse()?,
        &certificate,
        request,
        call,
    ))?;
    let mut bytes = mss_transport::encode_control(&response.header)?;
    bytes.push(b'\n');
    bytes.extend(response.body);
    Ok(env.byte_array_from_slice(&bytes)?.into_raw())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_featureOpen(
    mut env: JNIEnv,
    _class: JClass,
    pool: jlong,
) -> jlong {
    match register_feature((pool > 0).then_some(pool as u64)) {
        Ok(id) => id as jlong,
        Err(error) => {
            let _ = env.throw_new("java/lang/IllegalStateException", error.to_string());
            0
        }
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_featureClose(
    _env: JNIEnv,
    _class: JClass,
    id: jlong,
) {
    cancel_feature(id as u64)
}
/// Closes the client's shared connections and returns how many it opened.
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_featureRelease(
    _env: JNIEnv,
    _class: JClass,
    pool: jlong,
) -> jni::sys::jint {
    crate::feature_pool::release(pool as u64) as jni::sys::jint
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_featureCall(
    mut env: JNIEnv,
    _class: JClass,
    id: jlong,
    host: JString,
    cert: JByteArray,
    request: JString,
) -> jbyteArray {
    match jni_feature_call(&mut env, id as u64, host, cert, request) {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = env.throw_new(feature_exception(&error), error.to_string());
            std::ptr::null_mut()
        }
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_feature(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    cert: JByteArray,
    request: JString,
) -> jbyteArray {
    let result = register_feature(None).and_then(|id| {
        let response = jni_feature_call(&mut env, id, host, cert, request);
        cancel_feature(id);
        response
    });
    match result {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = env.throw_new(feature_exception(&error), error.to_string());
            std::ptr::null_mut()
        }
    }
}
/// The Java exception for a failed feature call. A device the host removed gets
/// `RevokedException` (an `IOException`), so callers can offer to pair again.
fn feature_exception(error: &anyhow::Error) -> &'static str {
    if mss_transport::is_revoked(error) {
        "app/mygs/receiver/RevokedException"
    } else {
        "java/io/IOException"
    }
}

#[cfg(test)]
mod feature_tests {
    use super::*;
    /// The host's figures ride the session's own connection as a feature stream; a refusal is an error, not an empty reading.
    #[tokio::test]
    async fn host_metrics_use_the_session_connection() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            for status in [200u16, 403] {
                let (mut send, mut recv) = conn.accept_bi().await.unwrap();
                let envelope: Value = mss_transport::read_json(&mut recv).await.unwrap();
                assert_eq!(envelope["action"]["type"], "feature");
                assert_eq!(
                    envelope["action"]["request"]["path"],
                    "/mygs/v1/host/metrics"
                );
                assert_eq!(envelope["action"]["request"]["method"], "GET");
                let body = br#"{"cpu":{"usage_pct":12.5}}"#.to_vec();
                let header = mss_transport::feature::FeatureReplyHeader {
                    request_id: 1,
                    status,
                    content_type: "application/json".into(),
                    length: body.len() as u32,
                    etag: None,
                };
                mss_transport::feature::write_response(
                    &mut send,
                    &mss_transport::feature::FeatureResponse { header, body },
                )
                .await
                .unwrap();
                send.finish().unwrap();
            }
            conn.closed().await;
        });
        let (_endpoint, conn) = mss_transport::connect(address, identity.certificate_der()).await?;
        assert_eq!(host_metrics(conn.clone()).await?["cpu"]["usage_pct"], 12.5);
        assert!(host_metrics(conn.clone()).await.is_err());
        conn.close(0u32.into(), b"done");
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
    fn request() -> mss_transport::feature::FeatureRequest {
        serde_json::from_value(json!({"request_id":7,"method":"GET","path":"/mygs/v1/library"}))
            .unwrap()
    }
    #[tokio::test]
    async fn feature_binary_reply_uses_own_pinned_authenticated_connection() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let conn = crate::group::testing::accept(&server).await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let envelope: Value = mss_transport::read_json(&mut recv).await.unwrap();
            assert!(envelope.get("credential").is_none());
            assert_eq!(envelope["action"]["type"], "feature");
            let response = mss_transport::feature::FeatureResponse {
                header: mss_transport::feature::FeatureReplyHeader {
                    request_id: 7,
                    status: 200,
                    content_type: "image/png".into(),
                    length: 4,
                    etag: Some("fixture".into()),
                },
                body: vec![0, 255, 10, 0],
            };
            mss_transport::feature::write_response(&mut send, &response)
                .await
                .unwrap();
            send.finish().unwrap();
            conn.closed().await;
        });
        let state = Arc::new(FeatureCall::pooled(None));
        let response =
            feature_roundtrip(address, identity.certificate_der(), request(), state).await?;
        assert_eq!(response.body, vec![0, 255, 10, 0]);
        assert_eq!(response.header.etag.as_deref(), Some("fixture"));
        tokio::time::timeout(std::time::Duration::from_secs(1), serving).await??;
        Ok(())
    }
    #[tokio::test]
    async fn cancelling_pending_feature_closes_real_socket_promptly() -> anyhow::Result<()> {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let (accepted, ready) = tokio::sync::oneshot::channel();
        let serving = tokio::spawn(async move {
            let conn = crate::group::testing::accept(&server).await.unwrap();
            let (_send, mut recv) = conn.accept_bi().await.unwrap();
            let _: Value = mss_transport::read_json(&mut recv).await.unwrap();
            accepted.send(()).unwrap();
            conn.closed().await;
        });
        let state = Arc::new(FeatureCall::pooled(None));
        let running = state.clone();
        let cert = identity.certificate_der().to_vec();
        let worker =
            tokio::spawn(
                async move { feature_roundtrip(address, &cert, request(), running).await },
            );
        tokio::time::timeout(std::time::Duration::from_secs(2), ready).await??;
        state.cancel();
        let error = tokio::time::timeout(std::time::Duration::from_millis(500), worker)
            .await??
            .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
        tokio::time::timeout(std::time::Duration::from_millis(500), serving).await??;
        Ok(())
    }
    #[test]
    fn a_removed_device_gets_the_revoked_exception_on_feature_calls() {
        assert_eq!(
            feature_exception(&anyhow::Error::from(mss_transport::Revoked)),
            "app/mygs/receiver/RevokedException"
        );
        assert_eq!(
            feature_exception(&anyhow::anyhow!("feature timed out")),
            "java/io/IOException"
        );
    }
    #[test]
    fn feature_handle_is_one_use_even_after_first_call_finishes() {
        let state = FeatureCall::pooled(None);
        assert!(state.claim().is_ok());
        assert!(state.claim().is_err());
        state.cancel();
        assert!(state.claim().is_err());
    }
}

#[cfg(test)]
mod udp_trust_tests {
    use super::*;

    #[test]
    fn an_audio_gap_is_released_at_the_next_fec_group_unless_reordered_or_early_loss_is_off() {
        let now = Instant::now();
        let audio = |id: u64| mss_transport::MediaFrame {
            kind: MediaKind::Audio,
            epoch: 8,
            frame_id: id,
            pts_ns: Some(5_000_000 * (id + 1)),
            payload: vec![id as u8; 960],
        };
        for (early_loss, reordered, released) in [
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let options = ReceiverOptions {
                late_window: VIDEO_WINDOW,
                early_loss,
                request_recovery: true,
                ref_invalidation: false,
                delivery_reports: false,
                drop_events: false,
            };
            let mut media = ReceiverMedia::new(
                8,
                true,
                Default::default(),
                mss_audio::AudioCodec::RawPcm,
                0,
                options,
            )
            .unwrap();
            if reordered {
                media.audio_reorder.mark(now);
            }
            // Packet 1 is lost; 2 and 3 of its group may still be repaired by parity.
            let mut out = 0;
            for id in [0, 2, 3] {
                out += media.push_audio(audio(id), now).len();
            }
            assert_eq!(out, 1);
            let out = media.push_audio(audio(4), now).len();
            assert_eq!(
                out,
                if released { 3 } else { 0 },
                "{early_loss} {reordered}"
            );
            if reordered {
                let later = now + mss_transport::AUDIO_REORDER_GRACE;
                assert_eq!(media.drain_audio(later).len(), 3);
            }
        }
    }

    #[test]
    fn a_lost_frame_is_given_up_when_a_newer_frame_arrives_unless_early_loss_is_off() {
        use crate::drop_log::DropCause;
        for early_loss in [true, false] {
            let (commands, _) = tokio::sync::mpsc::channel(8);
            let client = Client {
                stopped: AtomicBool::new(false),
                commands,
                input: Mutex::new(None),
                input_wake: tokio::sync::Notify::new(),
                events: Default::default(),
                microphone: Default::default(),
                close: Default::default(),
            };
            let options = ReceiverOptions {
                late_window: VIDEO_WINDOW,
                early_loss,
                request_recovery: true,
                ref_invalidation: false,
                delivery_reports: false,
                drop_events: false,
            };
            let mut media = ReceiverMedia::new(
                8,
                true,
                Default::default(),
                mss_audio::AudioCodec::RawPcm,
                0,
                options,
            )
            .unwrap();
            // Past the careful start of a stream.
            media
                .reorder
                .arrived(0, true, Instant::now() - mss_transport::REORDER_MEMORY);
            let mut units = mss_transport::AccessUnitEncoder::default();
            let mut fec = mss_transport::FecEncoder::default();
            // Frame 1 is lost with its parity; frames 0 and 2 arrive in order.
            for pts in [1, 2, 3] {
                let mut frames = vec![];
                for shard in units.encode(8, pts, &[pts as u8; 100]).unwrap() {
                    frames.extend(fec.push(shard).unwrap());
                }
                frames.extend(fec.flush().unwrap());
                for frame in frames.into_iter().filter(|_| pts != 2) {
                    for packet in mss_transport::fragment_timed(
                        frame.kind,
                        8,
                        frame.frame_id,
                        frame.pts_ns.unwrap(),
                        &frame.payload,
                        1200,
                    )
                    .unwrap()
                    {
                        media
                            .receive(&client, &packet, true, 8, &mut None, Instant::now())
                            .unwrap();
                    }
                }
            }
            let drops: Vec<_> = client
                .events
                .lock()
                .unwrap()
                .drops
                .events()
                .map(|event| (event.id, event.cause))
                .filter(|(_, cause)| *cause != DropCause::KeyframeWait)
                .collect();
            if early_loss {
                assert_eq!(drops, [(1, DropCause::EarlyLoss)]);
            } else {
                assert!(drops.is_empty());
            }
        }
    }

    #[test]
    fn udp_drops_non_media_and_invalid_packets_while_quic_stays_strict() {
        let (commands, _) = tokio::sync::mpsc::channel(8);
        let client = Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        };
        let options = ReceiverOptions {
            late_window: VIDEO_WINDOW,
            early_loss: true,
            request_recovery: false,
            ref_invalidation: false,
            delivery_reports: false,
            drop_events: false,
        };
        let mut media = ReceiverMedia::new(
            8,
            true,
            Default::default(),
            mss_audio::AudioCodec::RawPcm,
            0,
            options,
        )
        .unwrap();
        let packet = |kind, id| {
            mss_transport::fragment_epoch(kind, 8, id, b"garbage", 1200)
                .unwrap()
                .remove(0)
        };
        let mut feedback = None;
        // Feedback over UDP is ignored; untimed clocked audio is dropped, not fatal.
        media
            .receive(
                &client,
                &packet(MediaKind::Feedback, 1),
                true,
                8,
                &mut feedback,
                Instant::now(),
            )
            .unwrap();
        assert_eq!(feedback, None);
        media
            .receive(
                &client,
                &packet(MediaKind::Audio, 2),
                true,
                8,
                &mut feedback,
                Instant::now(),
            )
            .unwrap();
        media
            .receive(&client, b"short", true, 8, &mut feedback, Instant::now())
            .unwrap();
        assert_eq!(media.udp_rejected, 3);
        // The same frames over QUIC keep the strict path.
        media
            .receive(
                &client,
                &packet(MediaKind::Feedback, 3),
                false,
                8,
                &mut feedback,
                Instant::now(),
            )
            .unwrap();
        assert_eq!(feedback, Some(3));
        assert!(
            media
                .receive(
                    &client,
                    &packet(MediaKind::Audio, 4),
                    false,
                    8,
                    &mut feedback,
                    Instant::now(),
                )
                .is_err()
        );
        assert_eq!(media.udp_rejected, 3);
    }

    #[test]
    fn the_sps_fix_up_survives_a_format_change_and_asks_for_a_key_frame_only_once() {
        use crate::recovery::Codec;
        let (commands, _) = tokio::sync::mpsc::channel(8);
        let client = Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        };
        let options = ReceiverOptions {
            late_window: VIDEO_WINDOW,
            early_loss: true,
            request_recovery: true,
            ref_invalidation: false,
            delivery_reports: false,
            drop_events: false,
        };
        let format = |epoch, codec: Option<&str>| SessionEvent::StreamFormat {
            epoch,
            width: 1280,
            height: 720,
            fps: 60,
            codec: codec.map(str::to_owned),
            hdr: None,
        };
        let mut media = Some(
            ReceiverMedia::new(
                8,
                true,
                Codec::H264,
                mss_audio::AudioCodec::RawPcm,
                0,
                options,
            )
            .unwrap(),
        );
        // No stream, or a stream that sent unpatched units: a key frame is needed.
        assert!(enable_sps_patch(None));
        assert!(enable_sps_patch(media.as_mut()));
        // The command repeats on every decoder configure: no second key frame.
        assert!(!enable_sps_patch(media.as_mut()));
        let media = media.as_mut().unwrap();
        media.switch_format(&client, format(9, None)).unwrap();
        assert!(media.demux.patch_sps);
        assert!(!enable_sps_patch(Some(media)));
        // Only H.264 is patched; back on H.264 the decoder asks again.
        media
            .switch_format(&client, format(10, Some("hevc")))
            .unwrap();
        assert!(!media.demux.patch_sps);
        media
            .switch_format(&client, format(11, Some("h264")))
            .unwrap();
        assert!(!media.demux.patch_sps);
        assert!(enable_sps_patch(Some(media)));
    }
}

#[cfg(test)]
mod feature_bounds_tests {
    use super::*;
    #[tokio::test]
    async fn feature_total_deadline_includes_waiting_for_sdk_admission() {
        let mut state = FeatureCall::pooled(None);
        state.started = Instant::now() - std::time::Duration::from_secs(21);
        let request = serde_json::from_value(
            json!({"request_id":1,"method":"GET","path":"/mygs/v1/library"}),
        )
        .unwrap();
        let identity = mss_transport::ServerIdentity::generate().unwrap();
        let error = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            feature_roundtrip(
                "127.0.0.1:9".parse().unwrap(),
                identity.certificate_der(),
                request,
                Arc::new(state),
            ),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.to_string().contains("timed out"));
    }
    #[test]
    fn feature_admission_and_registry_are_bounded_and_released() {
        let mut handles = Vec::new();
        for _ in 0..64 {
            handles.push(register_feature(None).unwrap());
        }
        assert!(register_feature(None).is_err());
        for id in handles {
            cancel_feature(id);
        }
        let id = register_feature(None).unwrap();
        cancel_feature(id);
        let address = "127.0.0.1:12349".parse().unwrap();
        let mut permits = Vec::new();
        for _ in 0..4 {
            permits.push(FeatureHostPermit::acquire(address, b"fixture").unwrap());
        }
        assert!(FeatureHostPermit::acquire(address, b"fixture").is_err());
        permits.pop();
        assert!(FeatureHostPermit::acquire(address, b"fixture").is_ok());
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_stats(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jni::sys::jstring {
    let client = clients().lock().unwrap().get(&(handle as u64)).cloned();
    let Some(client) = client else {
        return std::ptr::null_mut();
    };
    let stats = client.events.lock().unwrap().stats();
    serde_json::to_string(&stats)
        .ok()
        .and_then(|json| env.new_string(json).ok())
        .map_or(std::ptr::null_mut(), JString::into_raw)
}

#[cfg(test)]
mod ref_invalidation_tests {
    use super::*;

    const IDR: &[u8] = &[
        0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
    ];
    const P: &[u8] = &[0, 0, 1, 0x41, 0xe0];

    struct Stream {
        client: Client,
        media: ReceiverMedia,
        units: mss_transport::AccessUnitEncoder,
        now: Instant,
    }
    impl Stream {
        fn new(ref_invalidation: bool) -> Self {
            let (commands, _) = tokio::sync::mpsc::channel(8);
            let client = Client {
                stopped: AtomicBool::new(false),
                commands,
                input: Mutex::new(None),
                input_wake: tokio::sync::Notify::new(),
                events: Default::default(),
                microphone: Default::default(),
                close: Default::default(),
            };
            let options = ReceiverOptions {
                late_window: VIDEO_WINDOW,
                early_loss: true,
                request_recovery: true,
                ref_invalidation,
                delivery_reports: false,
                drop_events: false,
            };
            let media = ReceiverMedia::new(
                8,
                true,
                Default::default(),
                mss_audio::AudioCodec::RawPcm,
                0,
                options,
            )
            .unwrap();
            client
                .events
                .lock()
                .unwrap()
                .start_video(Default::default());
            Self {
                client,
                media,
                units: Default::default(),
                now: Instant::now(),
            }
        }
        /// Encodes the next unit; a lost one never reaches the receiver.
        fn unit(&mut self, payload: &[u8], lost: bool) {
            let pts = 1_000_000 * (self.units.next_access_unit_id() + 1);
            for shard in self.units.encode(8, pts, payload).unwrap() {
                let packets = mss_transport::fragment_timed(
                    MediaKind::Video,
                    8,
                    shard.frame_id,
                    pts,
                    &shard.payload,
                    1200,
                )
                .unwrap();
                for packet in packets.iter().filter(|_| !lost) {
                    self.media
                        .receive(&self.client, packet, false, 8, &mut None, Instant::now())
                        .unwrap();
                }
            }
            self.now += Duration::from_millis(200);
            self.media.drain(&self.client, self.now);
        }
        fn recovery_point(&mut self, first: u64, at: u64) {
            let payload = mss_transport::encode_frames_lost(first, at);
            for packet in
                mss_transport::fragment_epoch(MediaKind::Control, 8, at, &payload, 1200).unwrap()
            {
                self.media
                    .receive(&self.client, &packet, false, 8, &mut None, Instant::now())
                    .unwrap();
            }
        }
        /// Kinds of the queued events: 1 is a picture, 5 a decoder reset.
        fn events(&self) -> Vec<u8> {
            let mut events = self.client.events.lock().unwrap();
            std::iter::from_fn(|| events.pop())
                .map(|e| e[0])
                .filter(|k| *k != 6)
                .collect()
        }
    }

    #[test]
    fn a_gap_keeps_the_decoder_and_a_named_recovery_point_resumes_without_a_keyframe() {
        let mut stream = Stream::new(true);
        stream.unit(IDR, false);
        stream.unit(P, false);
        stream.unit(P, true); // unit 2 is lost
        stream.unit(P, false);
        assert_eq!(
            stream.events(),
            [1, 1],
            "both pictures stay and no reset is sent"
        );
        assert!(stream.client.events.lock().unwrap().needs_keyframe());
        assert_eq!(stream.media.lost_frames(&stream.client), Some((2, 3)));
        // A recovery point for a later loss still references unit 2.
        stream.recovery_point(3, 4);
        stream.unit(P, false);
        assert!(stream.events().is_empty());
        stream.recovery_point(2, 5);
        stream.unit(P, false);
        stream.unit(P, false);
        assert_eq!(stream.events(), [1, 1]);
        assert!(!stream.client.events.lock().unwrap().needs_keyframe());
        assert_eq!(stream.media.lost_frames(&stream.client), None);
    }

    #[test]
    fn an_old_host_gets_the_reset_and_keyframe_requests_of_request() {
        let mut stream = Stream::new(false);
        stream.unit(IDR, false);
        stream.unit(P, true);
        stream.unit(P, false);
        assert_eq!(
            stream.events(),
            [5],
            "the queued picture is dropped with the reset"
        );
        assert_eq!(stream.media.lost_frames(&stream.client), None);
        // A recovery point is ignored: only an IDR opens the gate.
        stream.recovery_point(1, 3);
        stream.unit(P, false);
        assert!(stream.client.events.lock().unwrap().needs_keyframe());
        stream.unit(IDR, false);
        assert!(!stream.client.events.lock().unwrap().needs_keyframe());
    }

    #[test]
    fn a_decoder_reset_or_three_reports_fall_back_to_a_keyframe_request() {
        let mut stream = Stream::new(true);
        stream.unit(IDR, false);
        stream.unit(P, true);
        stream.unit(P, false);
        for _ in 0..3 {
            assert_eq!(stream.media.lost_frames(&stream.client), Some((1, 2)));
        }
        assert_eq!(stream.media.lost_frames(&stream.client), None);

        let mut stream = Stream::new(true);
        stream.unit(IDR, false);
        stream.unit(P, true);
        stream.unit(P, false);
        // The decoder asked for a key frame: what it holds is unknown.
        stream.client.events.lock().unwrap().request_keyframe();
        assert_eq!(stream.media.lost_frames(&stream.client), None);
        stream.recovery_point(1, 3);
        stream.unit(P, false);
        assert!(stream.client.events.lock().unwrap().needs_keyframe());
    }
    #[test]
    fn game_ready_progress_is_a_starting_game_update() {
        let frame = json!({"mygs_launch_progress":3,"phase":"starting",
            "stages":["checking","starting_game","playing"],"stage":"starting_game","note":"slow"});
        let event = launch_progress_event(&frame).unwrap();
        assert_eq!(event["phase"], "starting");
        assert_eq!(event["note"], "slow");
        let mut wrong = frame;
        wrong["phase"] = json!("preparing");
        assert!(launch_progress_event(&wrong).is_err());
    }

    #[test]
    fn a_progress_frame_becomes_the_launch_progress_event_and_bad_ones_are_refused() {
        assert_eq!(
            launch_progress_event(&json!({"mygs_launch_progress":1,"phase":"preparing"})).unwrap(),
            json!({"ok":true,"mygs_action":"launch_progress","phase":"preparing"})
        );
        let v2 = |stage: &str, note: Value| {
            json!({"mygs_launch_progress":2,"phase":"preparing",
                "stages":["checking","signing_in"],"stage":stage,"note":note})
        };
        assert_eq!(
            launch_progress_event(&v2("signing_in", json!("slow"))).unwrap(),
            json!({"ok":true,"mygs_action":"launch_progress","phase":"preparing",
                "stage":"signing_in","stages":["checking","signing_in"],"note":"slow"})
        );
        assert_eq!(
            launch_progress_event(&v2("checking", Value::Null)).unwrap()["note"],
            Value::Null
        );
        // A store update's progress reaches the app; only while preparing, 0 to 1.
        let mut updating = v2("checking", Value::Null);
        updating["progress"] = json!(0.4);
        assert_eq!(launch_progress_event(&updating).unwrap()["progress"], 0.4);
        let mut too_far = updating.clone();
        too_far["progress"] = json!(2);
        let mut starting = updating.clone();
        starting["phase"] = json!("starting");
        for bad in [
            too_far,
            starting,
            v2("made_up", Value::Null),
            v2("checking", json!("fast")),
            json!({"mygs_launch_progress":2,"phase":"preparing"}),
            json!({"mygs_launch_progress":3,"phase":"preparing"}),
            json!({"mygs_launch_progress":1,"phase":"accepted"}),
        ] {
            assert!(launch_progress_event(&bad).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod bad_frame_tests {
    use super::*;

    fn client() -> Client {
        Client {
            stopped: AtomicBool::new(false),
            commands: tokio::sync::mpsc::channel(1).0,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        }
    }

    fn tags(client: &Client) -> Vec<u8> {
        std::iter::from_fn(|| client.events.lock().unwrap().pop())
            .map(|event| event[0])
            .collect()
    }

    #[test]
    fn a_frame_that_fails_to_decode_is_dropped_and_the_stream_goes_on() {
        let client = client();
        let mut audio = crate::audio::AudioReceiver::new(mss_audio::AudioCodec::RawPcm, 1).unwrap();
        let frame = |kind, pts_ns| mss_transport::MediaFrame {
            kind,
            epoch: 1,
            pts_ns,
            frame_id: 0,
            payload: vec![],
        };
        deliver_audio(&client, &mut audio, frame(MediaKind::Audio, None));
        assert_eq!(tags(&client), [7]);
        let mut demux = crate::demux::TsDemux::new();
        let delivery = Delivery {
            frame: frame(MediaKind::Video, None),
            skipped: 0,
        };
        deliver_video(&client, &mut demux, delivery, true, false);
        // A reset (tag 5) asks for a key frame; no connection_error (tag 0) ends the stream.
        let tags = tags(&client);
        assert!(
            tags.contains(&5) && tags.contains(&7) && !tags.contains(&0),
            "{tags:?}"
        );
    }
}

#[cfg(test)]
mod failure_close_tests {
    use super::*;

    #[tokio::test]
    async fn a_failed_worker_closes_the_connection_before_its_runtime_drops() -> anyhow::Result<()>
    {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let serving = tokio::spawn(async move {
            let peer = crate::group::testing::accept(&server).await?;
            let (mut send, mut recv) = peer.accept_bi().await?;
            let _: Value = mss_transport::read_json(&mut recv).await?;
            // Not an object: the worker fails on it.
            mss_transport::write_json(&mut send, &json!([])).await?;
            send.finish()?;
            Ok::<_, anyhow::Error>(peer.closed().await)
        });
        let certificate = identity.certificate_der().to_vec();
        // As in Native.open, the worker's own runtime is dropped as soon as it returns; one
        // thread makes sure nothing else drives the connection after that.
        let worker = std::thread::spawn(move || {
            let (commands, mut rx) = tokio::sync::mpsc::channel(8);
            let client = Arc::new(Client {
                stopped: AtomicBool::new(false),
                commands,
                input: Mutex::new(None),
                input_wake: tokio::sync::Notify::new(),
                events: Default::default(),
                microphone: Default::default(),
                close: Default::default(),
            });
            client.commands.try_send(json!({"type":"status"})).unwrap();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(run_client(address, &certificate, client, &mut rx))
        });
        let closed = tokio::time::timeout(std::time::Duration::from_secs(3), serving).await???;
        assert!(
            matches!(closed, quinn::ConnectionError::ApplicationClosed(_)),
            "{closed:?}"
        );
        assert!(worker.join().unwrap().is_err());
        Ok(())
    }
}

#[path = "audio_conceal.rs"]
mod audio_conceal;
#[cfg(test)]
#[path = "audio_conceal_tests.rs"]
mod audio_conceal_tests;
