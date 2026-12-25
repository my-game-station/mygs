//! Bounded mailbox for the extension producer's session socket.
use mygs_page::standard::{Applied, KEYS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::time::Instant;

pub(crate) const PACKET_LIMIT: usize = 8192;
pub(crate) const MAX_DIMENSION: u32 = 8192;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputMode {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl OutputMode {
    pub(crate) fn parse(packet: &Value) -> Option<Self> {
        let field = |name| u32::try_from(packet[name].as_u64()?).ok();
        let mode = Self {
            width: field("width")?,
            height: field("height")?,
            fps: field("fps")?,
        };
        mode.valid().then_some(mode)
    }

    fn valid(self) -> bool {
        (2..=MAX_DIMENSION).contains(&self.width)
            && (2..=MAX_DIMENSION).contains(&self.height)
            && (1..=360).contains(&self.fps)
    }
}

/// The producer's acknowledged standard settings, item values and refusals.
#[derive(Clone, Debug, PartialEq)]
pub struct AppliedReply {
    pub applied: Applied,
    pub values: Map<String, Value>,
    pub refused: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyError {
    Busy,
    Unavailable,
    Invalid,
    Timeout,
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Busy => "a settings change is already in progress",
            Self::Unavailable => "the live settings producer is unavailable",
            Self::Invalid => "invalid live settings message",
            Self::Timeout => "the live settings producer timed out",
        })
    }
}

impl std::error::Error for ApplyError {}

#[derive(Default)]
struct Mailbox {
    generation: u64,
    version: Option<u32>,
    last_id: u64,
    apply: Option<Apply>,
    output_seq: u64,
    output: Option<(OutputMode, Instant)>,
    paused: Option<bool>,
}

struct Apply {
    id: u64,
    packet: Vec<u8>,
    requested: Map<String, Value>,
    dispatched_after: Option<u64>,
    reply_deadline: Instant,
    reply: Option<(Result<AppliedReply, ApplyError>, Instant)>,
    clock: Option<Handle>,
    changed: Arc<Notify>,
}

impl Apply {
    // The socket loop runs on a native thread. Use the caller's clock there too.
    fn now(&self) -> Instant {
        let _clock = self.clock.as_ref().map(Handle::enter);
        Instant::now()
    }
}

/// A handle to the single producer connection and its outbound settings mailbox.
#[derive(Clone)]
pub struct SessionChannel {
    mailbox: Arc<Mutex<Mailbox>>,
    streamed: bool,
}

impl SessionChannel {
    pub(crate) fn new(streamed: bool) -> Self {
        Self {
            mailbox: Arc::new(Mutex::new(Mailbox::default())),
            streamed,
        }
    }

    pub fn version(&self) -> Option<u32> {
        self.mailbox.lock().unwrap().version
    }

    /// The accepted v2 connection, independent of the lifetime of the feed.
    pub fn live_generation(&self) -> Option<u64> {
        let mailbox = self.mailbox.lock().unwrap();
        (mailbox.version == Some(2)).then_some(mailbox.generation)
    }

    pub fn set_paused(&self, paused: bool) {
        if self.streamed {
            self.mailbox.lock().unwrap().paused = Some(paused);
        }
    }

    pub(crate) fn paused(&self) -> Option<bool> {
        self.mailbox.lock().unwrap().paused
    }

    pub fn begin_apply(&self, values: Map<String, Value>) -> Result<PendingApply, ApplyError> {
        let generation = self.live_generation().ok_or(ApplyError::Unavailable)?;
        self.begin_apply_for(generation, values)
    }

    pub fn begin_apply_for(
        &self,
        generation: u64,
        values: Map<String, Value>,
    ) -> Result<PendingApply, ApplyError> {
        let mut mailbox = self.mailbox.lock().unwrap();
        if mailbox.version != Some(2) || mailbox.generation != generation {
            return Err(ApplyError::Unavailable);
        }
        if let Some(current) = &mailbox.apply {
            if current.reply.is_some() || current.now() < current.reply_deadline {
                return Err(ApplyError::Busy);
            }
            current.changed.notify_one();
        }
        let id = mailbox
            .last_id
            .checked_add(1)
            .ok_or(ApplyError::Unavailable)?;
        let packet = serde_json::to_vec(&json!({"type":"settings.apply","id":id,"values":values}))
            .map_err(|_| ApplyError::Invalid)?;
        if packet.len() > PACKET_LIMIT || values.contains_key("display.hdr") {
            return Err(ApplyError::Invalid);
        }
        let changed = Arc::new(Notify::new());
        let reply_deadline = Instant::now() + DEADLINE;
        mailbox.last_id = id;
        mailbox.apply = Some(Apply {
            id,
            packet,
            requested: values,
            dispatched_after: None,
            reply_deadline,
            reply: None,
            clock: Handle::try_current().ok(),
            changed: changed.clone(),
        });
        Ok(PendingApply {
            channel: self.clone(),
            generation: mailbox.generation,
            id,
            changed,
        })
    }

    pub(crate) fn connect(&self) -> u64 {
        let mut mailbox = self.mailbox.lock().unwrap();
        mailbox.generation += 1;
        mailbox.generation
    }

    pub(crate) fn accept(&self, generation: u64, version: u32) {
        let mut mailbox = self.mailbox.lock().unwrap();
        if mailbox.generation == generation {
            mailbox.version = Some(version);
        }
    }

    pub(crate) fn disconnect(&self, generation: u64) {
        let mut mailbox = self.mailbox.lock().unwrap();
        if mailbox.generation == generation {
            if let Some(apply) = mailbox.apply.take() {
                apply.changed.notify_one();
            }
            *mailbox = Mailbox {
                generation,
                paused: mailbox.paused,
                ..Mailbox::default()
            };
        }
    }

    pub(crate) fn drain_apply(
        &self,
        generation: u64,
        send: impl FnOnce(&[u8]) -> anyhow::Result<bool>,
    ) -> anyhow::Result<()> {
        let mut mailbox = self.mailbox.lock().unwrap();
        let baseline = mailbox.output_seq;
        if mailbox.generation == generation
            && let Some(apply) = &mut mailbox.apply
            && !apply.packet.is_empty()
        {
            if apply.now() >= apply.reply_deadline {
                apply.packet.clear();
            } else if send(&apply.packet)? {
                apply.dispatched_after = Some(baseline);
                apply.packet.clear();
            }
        }
        Ok(())
    }

    pub(crate) fn reply(&self, generation: u64, packet: &Value) {
        let mut mailbox = self.mailbox.lock().unwrap();
        if mailbox.generation == generation
            && let Some(apply) = &mut mailbox.apply
            && apply.dispatched_after.is_some()
            && packet["id"].as_u64() == Some(apply.id)
            && apply.reply.is_none()
        {
            let now = apply.now();
            if now < apply.reply_deadline {
                apply.reply = Some((parse_reply(packet, &apply.requested), now));
                apply.changed.notify_one();
            }
        }
    }

    pub(crate) fn record_output(&self, generation: u64, output: OutputMode) {
        let mut mailbox = self.mailbox.lock().unwrap();
        if mailbox.generation == generation && mailbox.version == Some(2) {
            let time = mailbox.apply.as_ref().map_or_else(Instant::now, Apply::now);
            mailbox.output_seq += 1;
            mailbox.output = Some((output, time));
            if let Some(apply) = &mailbox.apply {
                apply.changed.notify_one();
            }
        }
    }
}

fn parse_reply(packet: &Value, requested: &Map<String, Value>) -> Result<AppliedReply, ApplyError> {
    fn fields<'a>(
        packet: &'a Value,
        name: &str,
    ) -> Result<Option<&'a Map<String, Value>>, ApplyError> {
        packet
            .get(name)
            .map(|value| value.as_object().ok_or(ApplyError::Invalid))
            .transpose()
    }

    let standard = fields(packet, "applied")?;
    let items = fields(packet, "values")?;
    let reasons = fields(packet, "refused")?;
    let mut applied = Map::new();
    let mut values = Map::new();
    let mut refused = BTreeMap::new();
    for key in requested.keys() {
        if let Some(reason) = reasons.and_then(|map| map.get(key)) {
            let reason = reason.as_str().ok_or(ApplyError::Invalid)?;
            let line = reason
                .chars()
                .take_while(|c| !matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'))
                .take(80)
                .collect();
            refused.insert(key.clone(), line);
        } else if KEYS.contains(&key.as_str()) {
            if let Some(value) = standard
                .and_then(|map| map.get(key))
                .filter(|v| !v.is_null())
            {
                applied.insert(key.clone(), value.clone());
            } else {
                refused.insert(key.clone(), String::new());
            }
        } else if let Some(value) = items.and_then(|map| map.get(key)) {
            values.insert(key.clone(), value.clone());
        } else {
            refused.insert(key.clone(), String::new());
        }
    }
    let applied: Applied =
        serde_json::from_value(Value::Object(applied)).map_err(|_| ApplyError::Invalid)?;
    if applied.fps.is_some_and(|fps| !(1..=360).contains(&fps)) {
        return Err(ApplyError::Invalid);
    }
    if let Some(resolution) = &applied.resolution {
        let valid_dimension = |dimension: &str| {
            dimension
                .parse::<u32>()
                .is_ok_and(|n| (2..=MAX_DIMENSION).contains(&n))
        };
        if !resolution
            .split_once('x')
            .is_some_and(|(width, height)| valid_dimension(width) && valid_dimension(height))
        {
            return Err(ApplyError::Invalid);
        }
    }
    Ok(AppliedReply {
        applied,
        values,
        refused,
    })
}

/// Owns a transaction slot until it expires or this handle is dropped.
pub struct PendingApply {
    channel: SessionChannel,
    generation: u64,
    id: u64,
    changed: Arc<Notify>,
}

impl PendingApply {
    pub async fn applied(&mut self) -> Result<AppliedReply, ApplyError> {
        self.wait(|_, apply| {
            (
                apply.reply.as_ref().map(|(reply, _)| reply.clone()),
                apply.reply_deadline,
            )
        })
        .await
    }

    pub async fn output(&mut self, expected: OutputMode) -> Result<(), ApplyError> {
        if !expected.valid() {
            return Err(ApplyError::Invalid);
        }
        self.wait(|mailbox, apply| {
            let Some((reply, replied_at)) = &apply.reply else {
                return (None, apply.reply_deadline);
            };
            let deadline = *replied_at + DEADLINE;
            if let Err(error) = reply {
                return (Some(Err(*error)), deadline);
            }
            let confirmed = mailbox
                .output
                .filter(|(_, time)| {
                    *time < deadline
                        && apply
                            .dispatched_after
                            .is_some_and(|seq| mailbox.output_seq > seq)
                })
                .is_some_and(|(output, _)| output == expected);
            (confirmed.then_some(Ok(())), deadline)
        })
        .await
    }

    async fn wait<T>(
        &self,
        check: impl Fn(&Mailbox, &Apply) -> (Option<Result<T, ApplyError>>, Instant),
    ) -> Result<T, ApplyError> {
        loop {
            let change = self.changed.notified();
            let deadline = {
                let mut mailbox = self.channel.mailbox.lock().unwrap();
                if mailbox.generation != self.generation || mailbox.version != Some(2) {
                    return Err(ApplyError::Unavailable);
                }
                let apply = mailbox
                    .apply
                    .as_ref()
                    .filter(|apply| apply.id == self.id)
                    .ok_or(ApplyError::Timeout)?;
                let (result, deadline) = check(&mailbox, apply);
                if let Some(result) = result {
                    return result;
                }
                if apply.now() >= deadline {
                    mailbox.apply = None;
                    return Err(ApplyError::Timeout);
                }
                deadline
            };
            let _ = tokio::time::timeout_at(deadline, change).await;
        }
    }
}

impl Drop for PendingApply {
    fn drop(&mut self) {
        let mut mailbox = self.channel.mailbox.lock().unwrap();
        if mailbox.generation == self.generation
            && mailbox
                .apply
                .as_ref()
                .is_some_and(|apply| apply.id == self.id)
        {
            mailbox.apply = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Poll;

    #[tokio::test(start_paused = true)]
    async fn session_v2_ignores_late_results_and_uses_separate_deadlines() {
        let channel = SessionChannel::new(true);
        let mode = OutputMode {
            width: 1920,
            height: 1080,
            fps: 30,
        };
        let values = json!({"display.fps":30,"speed":2,"missing":true,"limited":1})
            .as_object()
            .unwrap()
            .clone();
        let reply = |id| {
            json!({
                "type":"settings.applied","id":id,
                "applied":{"display.fps":30,"display.vrr":true},
                "values":{"speed":2,"unrequested":99},
                "refused":{"limited":format!("{}\nsecond line", "é".repeat(81))}
            })
        };
        let send = |_: &[u8]| Ok(true);

        let old = channel.connect();
        channel.accept(old, 2);
        let mut stale = channel.begin_apply(values.clone()).unwrap();
        channel.drain_apply(old, send).unwrap();
        channel.disconnect(old);
        assert_eq!(stale.applied().await.unwrap_err(), ApplyError::Unavailable);
        let generation = channel.connect();
        channel.accept(generation, 2);

        let mut first = channel.begin_apply(values.clone()).unwrap();
        channel.drain_apply(generation, send).unwrap();
        channel.reply(old, &reply(1));
        channel.reply(generation, &reply(99));
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(
                std::pin::pin!(first.applied()).as_mut().poll(cx)
            ))
            .await,
            Poll::Pending
        ));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(first.applied().await.unwrap_err(), ApplyError::Timeout);

        channel.record_output(generation, mode);
        let mut second = channel.begin_apply(values.clone()).unwrap();
        channel.drain_apply(generation, send).unwrap();
        channel.reply(generation, &reply(1));
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(
                std::pin::pin!(second.applied()).as_mut().poll(cx)
            ))
            .await,
            Poll::Pending
        ));
        channel.reply(generation, &reply(2));
        let filtered = second.applied().await.unwrap();
        assert_eq!(filtered.applied.fps, Some(30));
        assert_eq!(filtered.applied.vrr, None);
        assert_eq!(Value::Object(filtered.values), json!({"speed":2}));
        assert_eq!(filtered.refused["missing"], "");
        assert_eq!(filtered.refused["limited"], "é".repeat(80));
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(matches!(
            std::future::poll_fn(|cx| Poll::Ready(
                std::pin::pin!(second.output(mode)).as_mut().poll(cx)
            ))
            .await,
            Poll::Pending
        ));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(second.output(mode).await, Err(ApplyError::Timeout));
        drop(second);

        let abandoned = channel.begin_apply(values.clone()).unwrap();
        drop(abandoned);
        let mut third = channel.begin_apply(values).unwrap();
        let mut backpressured = Vec::new();
        channel
            .drain_apply(generation, |packet| {
                backpressured.extend_from_slice(packet);
                Ok(false)
            })
            .unwrap();
        // A reply seen before the request reaches the socket cannot complete it.
        channel.reply(generation, &reply(4));
        channel
            .drain_apply(generation, |packet| {
                assert_eq!(packet, backpressured);
                Ok(true)
            })
            .unwrap();
        channel.record_output(generation, mode);
        channel.reply(generation, &reply(4));
        third.applied().await.unwrap();
        assert_eq!(third.output(mode).await, Ok(()));
        drop(third);

        let mut unsent = channel.begin_apply(Map::new()).unwrap();
        channel.drain_apply(generation, |_| Ok(false)).unwrap();
        tokio::time::advance(DEADLINE).await;
        channel
            .drain_apply(generation, |_| panic!("an expired request was sent"))
            .unwrap();
        assert_eq!(unsent.applied().await, Err(ApplyError::Timeout));
        let replacement = channel.begin_apply(Map::new()).unwrap();
        channel
            .drain_apply(generation, |packet| {
                assert_eq!(serde_json::from_slice::<Value>(packet).unwrap()["id"], 6);
                Ok(true)
            })
            .unwrap();
        drop(replacement);
        assert_eq!(
            channel
                .begin_apply(Map::from_iter([(
                    "large".into(),
                    json!("a".repeat(PACKET_LIMIT))
                )]))
                .err(),
            Some(ApplyError::Invalid)
        );
    }
}
