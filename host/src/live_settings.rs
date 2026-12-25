//! Sequence a prepared in-play change without owning the game's lifecycle or media.
use mss_capture::{AppliedReply, ApplyError, OutputMode, PendingApply};
use mygs_library::settings_registry;
use mygs_page::reach::effective;
use mygs_page::standard::{Applied, KEYS};
use mygs_page::validate::is_value;
use mygs_page::value::{coerce, holds};
use mygs_page::{Item, Kind, Reach, Restart, Scope};
use mygs_store_contract::codes;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveResult {
    pub applied: Applied,
    pub values: Map<String, Value>,
    pub refused: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveFailure {
    pub code: String,
    pub layer: Option<Layer>,
    pub partial: Option<Box<LiveResult>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    Source,
    Capture,
    Device,
    Encoder,
    Game,
}

impl LiveFailure {
    pub fn new(code: &str, layer: Option<Layer>) -> Self {
        Self {
            code: code.into(),
            layer,
            partial: None,
        }
    }

    pub(crate) fn refused(layer: Layer) -> Self {
        Self::new(codes::LIVE_REFUSED, Some(layer))
    }

    pub(crate) fn with_result(mut self, result: LiveResult) -> Self {
        self.partial = Some(Box::new(result));
        self
    }

    /// A bounded producer reason, suitable for a one-line reply.
    pub fn refusal_reason(&self) -> Option<String> {
        if self.code != codes::LIVE_REFUSED || self.layer != Some(Layer::Game) {
            return None;
        }
        let partial = self.partial.as_ref()?;
        partial.refused.values().find_map(|reason| {
            let line: String = reason
                .chars()
                .take_while(|c| !matches!(c, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}'))
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            (!line.trim().is_empty()).then_some(line)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LiveCapture {
    None,
    Gamescope,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct LiveContext {
    pub capture: LiveCapture,
    pub current: OutputMode,
    /// The display size from launch, independent of the game's current output.
    #[serde(default)]
    pub display: Option<(u32, u32)>,
    pub producer_version: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Destination {
    /// `None` means the playing device stores the acknowledged value itself.
    Standard {
        scope: Option<settings_registry::Scope>,
    },
    /// Retain the item vocabulary to check the producer's reply before saving.
    Item(Box<Item>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreparedLive {
    context: LiveContext,
    values: Map<String, Value>,
    destinations: BTreeMap<String, Destination>,
}

impl PreparedLive {
    /// Standard entries must already have passed the registry and source support checks.
    /// Every destination is derived from the active game's page, never the incoming values.
    pub fn new(
        context: LiveContext,
        mut values: Map<String, Value>,
        mut destinations: BTreeMap<String, Destination>,
        paired: bool,
    ) -> Result<Self, LiveFailure> {
        destinations.retain(|key, _| values.contains_key(key));
        if paired
            && destinations
                .iter()
                .any(|(key, destination)| match destination {
                    Destination::Standard { scope } => {
                        *scope == Some(settings_registry::Scope::Host)
                    }
                    Destination::Item(item) => owner_only(item, &values[key]),
                })
        {
            return Err(LiveFailure::new(codes::OWNER_ONLY, None));
        }

        if values.is_empty() {
            return Err(LiveFailure::new(codes::VALUE_INVALID, None));
        }
        if context.producer_version != Some(2) || values.contains_key("display.hdr") {
            return Err(LiveFailure::refused(Layer::Source));
        }
        for (key, value) in &mut values {
            match destinations.get(key) {
                Some(Destination::Standard { .. }) if KEYS.contains(&key.as_str()) => {}
                Some(Destination::Item(item))
                    if key == &item.id
                        && !KEYS.contains(&key.as_str())
                        && item.restart == Some(Restart::Live)
                        && item.scope.is_some()
                        && is_value(&item.kind) =>
                {
                    *value = coerce(item, value)
                        .ok_or_else(|| LiveFailure::new(codes::VALUE_INVALID, None))?;
                }
                _ => return Err(LiveFailure::refused(Layer::Source)),
            }
        }

        // Streamscope changes the stream's size and rate through Follow the game, not here.
        if context.capture == LiveCapture::Gamescope
            && (values.contains_key("display.resolution") || values.contains_key("display.fps"))
        {
            return Err(LiveFailure::refused(Layer::Capture));
        }
        output_mode(context.current, &values)
            .ok_or_else(|| LiveFailure::new(codes::VALUE_INVALID, None))?;
        Ok(Self {
            context,
            values,
            destinations,
        })
    }

    pub fn destinations(&self) -> &BTreeMap<String, Destination> {
        &self.destinations
    }
}

/// Whether only the host's owner may set `item`, which holds its value for the asking device,
/// to `value`. Every path that takes a paired device's write asks this: saved pages, store
/// pages and changes in play.
pub(crate) fn owner_only(item: &Item, value: &Value) -> bool {
    item.scope == Some(Scope::Machine)
        || effective(item) != Reach::Anywhere
        // Not away from the owner's option either.
        || takes_owner_option(item, &item.value)
        // A reset may land on one.
        || (value.is_null() && owner_options(item).next().is_some())
        || takes_owner_option(item, coerce(item, value).as_ref().unwrap_or(value))
}

fn owner_options(item: &Item) -> impl Iterator<Item = &str> {
    let options = match &item.kind {
        Kind::Choice { options, .. } | Kind::Multi { options, .. } => options.as_slice(),
        _ => &[],
    };
    options
        .iter()
        .filter(|c| c.reach.is_some_and(|r| r != Reach::Anywhere))
        .map(|c| c.value.as_str())
}

/// Whether `value` holds an option only the host's owner may take.
pub(crate) fn takes_owner_option(item: &Item, value: &Value) -> bool {
    let holds = |option: &str| match value {
        Value::Array(all) => all.iter().any(|v| v == option),
        one => one == option,
    };
    owner_options(item).any(holds)
}

pub(crate) fn output_mode(current: OutputMode, values: &Map<String, Value>) -> Option<OutputMode> {
    let mut mode = current;
    if let Some(value) = values.get("display.resolution") {
        let (width, height) = value.as_str()?.split_once('x')?;
        mode.width = width.parse().ok()?;
        mode.height = height.parse().ok()?;
    }
    if let Some(value) = values.get("display.fps") {
        mode.fps = value.as_u64()?.try_into().ok()?;
    }
    ((2..=8192).contains(&mode.width)
        && (2..=8192).contains(&mode.height)
        && (1..=360).contains(&mode.fps))
    .then_some(mode)
}

/// The caller owns the transaction slot across preparation, producer waits and persistence.
#[allow(async_fn_in_trait)]
pub trait LivePorts {
    fn begin_apply(&self, values: Map<String, Value>) -> Result<PendingApply, ApplyError>;
    async fn dispatch(&self, values: Map<String, Value>) -> Result<PendingApply, ApplyError> {
        self.begin_apply(values)
    }
    async fn restart_media(&mut self, mode: OutputMode) -> anyhow::Result<()>;
    /// The producer acknowledged a new output but it could not be committed.
    async fn output_failed(&mut self) {}
    async fn save(&mut self, result: &LiveResult) -> anyhow::Result<()>;
    /// Admission and the connection generation still match the prepared change.
    fn current(&self) -> bool;
    async fn is_current(&self) -> bool {
        self.current()
    }
}

#[derive(Debug)]
pub struct SessionEnded;

impl std::fmt::Display for SessionEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The live session ended before persistence.")
    }
}

impl std::error::Error for SessionEnded {}

async fn check_current(ports: &impl LivePorts) -> Result<(), LiveFailure> {
    if ports.is_current().await {
        Ok(())
    } else {
        Err(LiveFailure::new(codes::NOT_PLAYING, None))
    }
}

fn apply_failure(error: ApplyError) -> LiveFailure {
    match error {
        ApplyError::Busy => LiveFailure::new(codes::BUSY, None),
        ApplyError::Unavailable => LiveFailure::refused(Layer::Source),
        ApplyError::Invalid => LiveFailure::refused(Layer::Game),
        ApplyError::Timeout => LiveFailure::new(codes::LIVE_TIMEOUT, None),
    }
}

fn acknowledged(reply: AppliedReply, destinations: &BTreeMap<String, Destination>) -> LiveResult {
    let mut refused = reply.refused;
    refused.retain(|key, _| destinations.contains_key(key));
    let mut values = reply.values;
    values.retain(|key, value| match destinations.get(key) {
        Some(Destination::Item(item)) if holds(item, value) => true,
        Some(Destination::Item(_)) => {
            refused.insert(key.clone(), String::new());
            false
        }
        _ => false,
    });
    // Task 2 filters Applied fields against the request and decodes their wire types.
    LiveResult {
        applied: reply.applied,
        values,
        refused,
    }
}

pub async fn run(
    plan: PreparedLive,
    ports: &mut impl LivePorts,
) -> Result<LiveResult, LiveFailure> {
    check_current(ports).await?;
    let PreparedLive {
        context,
        values,
        destinations,
    } = plan;
    let pending = ports.dispatch(values).await;
    if pending.is_err() {
        check_current(ports).await?;
    }
    let mut pending = pending.map_err(apply_failure)?;
    let reply = pending.applied().await;
    if reply.is_err() {
        check_current(ports).await?;
    }
    let result = acknowledged(reply.map_err(apply_failure)?, &destinations);
    match commit(context, ports, &result).await {
        Ok(()) if result.refused.is_empty() => Ok(result),
        Ok(()) => Err(LiveFailure::refused(Layer::Game).with_result(result)),
        Err(error) => Err(error.with_result(result)),
    }
}

async fn commit(
    context: LiveContext,
    ports: &mut impl LivePorts,
    result: &LiveResult,
) -> Result<(), LiveFailure> {
    let standard = serde_json::to_value(&result.applied).expect("Applied serializes to JSON");
    let standard = standard.as_object().expect("Applied is a JSON object");
    let Some(mode) = output_mode(context.current, standard) else {
        ports.output_failed().await;
        return Err(LiveFailure::refused(Layer::Game));
    };
    if mode != context.current {
        let changed = async {
            check_current(ports).await?;
            let restarted = ports.restart_media(mode).await;
            check_current(ports).await?;
            restarted.map_err(|error| {
                mygs_library::log::line(
                    "live-settings",
                    &format!("media restart failed: {error:#}"),
                );
                LiveFailure::refused(Layer::Capture)
            })
        }
        .await;
        if let Err(failure) = changed {
            ports.output_failed().await;
            return Err(failure);
        }
    }
    if !standard.is_empty() || !result.values.is_empty() {
        check_current(ports).await?;
        let saved = ports.save(result).await;
        saved.map_err(|error| {
            if error.is::<SessionEnded>() {
                return LiveFailure::new(codes::NOT_PLAYING, None);
            }
            mygs_library::log::line("live-settings", &format!("persistence failed: {error:#}"));
            LiveFailure::new(codes::STORAGE, None)
        })?;
    }
    Ok(())
}

/// The stream worker calls the daemon with its existing admission proof.
pub async fn prepare_stream(
    runtime: &crate::launch_resolver::RuntimeContext,
    generation: u64,
    context: LiveContext,
    values: Map<String, Value>,
) -> Result<(u64, PreparedLive), LiveFailure> {
    let response = daemon_call(
        runtime,
        "/mygs/internal/live-prepare",
        serde_json::json!({
            "runtime": runtime.runtime_request("acquired"),
            "generation": generation,
            "context": context,
            "values": values,
        }),
    )
    .await?;
    let ticket = response["ticket"].as_u64().ok_or_else(daemon_unavailable)?;
    let plan =
        serde_json::from_value(response["plan"].clone()).map_err(|_| daemon_unavailable())?;
    Ok((ticket, plan))
}

pub async fn save_stream(
    runtime: &crate::launch_resolver::RuntimeContext,
    generation: u64,
    ticket: u64,
    result: &LiveResult,
) -> anyhow::Result<()> {
    daemon_call(
        runtime,
        "/mygs/internal/live-save",
        serde_json::json!({
            "runtime": runtime.runtime_request("acquired"),
            "generation": generation,
            "ticket": ticket,
            "result": result,
        }),
    )
    .await
    .map_err(|failure| {
        if failure.code == codes::NOT_PLAYING {
            SessionEnded.into()
        } else {
            anyhow::anyhow!("live settings save refused ({})", failure.code)
        }
    })?;
    Ok(())
}

fn daemon_unavailable() -> LiveFailure {
    LiveFailure::new(codes::EXTENSION_UNAVAILABLE, None)
}

async fn daemon_call(
    runtime: &crate::launch_resolver::RuntimeContext,
    path: &str,
    body: Value,
) -> Result<Value, LiveFailure> {
    let request = crate::feature::FeatureRequest {
        request_id: 0,
        method: "POST".into(),
        path: path.into(),
        body: Some(body),
        if_none_match: None,
    };
    let response = crate::feature::forward_owner(&runtime.api_socket, &runtime.client, &request)
        .await
        .map_err(|error| {
            mygs_library::log::line("live-settings", &format!("owner IPC failed: {error:#}"));
            daemon_unavailable()
        })?;
    if response.header.content_type != "application/json" {
        return Err(daemon_unavailable());
    }
    if response.header.status == 200 {
        let value: Value =
            serde_json::from_slice(&response.body).map_err(|_| daemon_unavailable())?;
        if value["ok"] == true {
            Ok(value)
        } else {
            Err(daemon_unavailable())
        }
    } else {
        Err(serde_json::from_slice(&response.body).unwrap_or_else(|_| daemon_unavailable()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mss_capture::{MetricsFeed, SessionChannel};
    use serde_json::json;
    use std::{
        cell::Cell,
        future::Future,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        pin::{Pin, pin},
        rc::Rc,
        task::{Context, Poll, Waker},
        time::{Duration, Instant},
    };

    const CURRENT: OutputMode = OutputMode {
        width: 1920,
        height: 1080,
        fps: 60,
    };
    const DOWNSHIFT: OutputMode = OutputMode { fps: 30, ..CURRENT };

    pub(crate) struct Producer {
        fd: OwnedFd,
        pub(crate) feed: std::sync::Arc<MetricsFeed>,
        _dir: tempfile::TempDir,
    }

    impl Producer {
        fn new(version: u32) -> Self {
            Self::bind(version, MetricsFeed::bind_local)
        }

        pub(crate) fn bind(
            version: u32,
            bind: impl FnOnce(&std::path::Path) -> anyhow::Result<MetricsFeed>,
        ) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let feed = std::sync::Arc::new(bind(dir.path()).unwrap());
            let path = feed.socket().as_os_str().as_encoded_bytes();
            let fd = unsafe {
                libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0)
            };
            assert!(fd >= 0);
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
            address.sun_family = libc::AF_UNIX as _;
            assert!(path.len() < address.sun_path.len());
            for (byte, &value) in address.sun_path.iter_mut().zip(path) {
                *byte = value as _;
            }
            assert_eq!(
                unsafe {
                    libc::connect(
                        fd.as_raw_fd(),
                        (&raw const address).cast(),
                        size_of_val(&address) as _,
                    )
                },
                0
            );
            let mut producer = Self {
                _dir: dir,
                feed,
                fd,
            };
            assert_eq!(producer.packet(2000).unwrap()["type"], "welcome");
            producer.send(json!({"type":"hello","version":version,"frames":false}));
            assert_eq!(producer.packet(2000).unwrap()["version"], version);
            let until = Instant::now() + Duration::from_secs(2);
            while producer.channel().version() != Some(version) {
                assert!(Instant::now() < until, "producer hello was not accepted");
                std::thread::yield_now();
            }
            producer
        }

        pub(crate) fn channel(&self) -> SessionChannel {
            self.feed.session_channel()
        }

        pub(crate) fn packet(&mut self, timeout_ms: i32) -> Option<Value> {
            let mut ready = libc::pollfd {
                fd: self.fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            match unsafe { libc::poll(&mut ready, 1, timeout_ms) } {
                0 => return None,
                1 => {}
                _ => panic!("poll failed: {}", std::io::Error::last_os_error()),
            }
            let mut bytes = [0u8; 8192];
            let size = unsafe {
                libc::recv(
                    self.fd.as_raw_fd(),
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                    0,
                )
            };
            assert!(size > 0);
            let packet: Value = serde_json::from_slice(&bytes[..size as usize]).unwrap();
            // The feed sends its initial metrics subscription independently of settings.
            if packet["type"] == "metrics.subscribe" {
                return self.packet(timeout_ms);
            }
            Some(packet)
        }

        pub(crate) fn send(&self, packet: Value) {
            let bytes = serde_json::to_vec(&packet).unwrap();
            assert_eq!(
                unsafe {
                    libc::send(
                        self.fd.as_raw_fd(),
                        bytes.as_ptr().cast(),
                        bytes.len(),
                        libc::MSG_NOSIGNAL,
                    )
                },
                bytes.len() as isize
            );
        }

        fn acknowledge(&self, id: &Value, fps: u32) {
            self.send(json!({"type":"settings.applied","id":id,"applied":{"display.fps":fps}}));
        }
    }

    struct Ports {
        channel: SessionChannel,
        sends: Cell<usize>,
        current: Rc<Cell<bool>>,
        mode: OutputMode,
        lose_on_restart: bool,
        restarts: usize,
        saves: Vec<LiveResult>,
        restarts_at_save: Vec<usize>,
    }

    impl Ports {
        fn new(producer: &Producer) -> Self {
            Self {
                channel: producer.channel(),
                sends: Cell::new(0),
                current: Rc::new(Cell::new(true)),
                mode: CURRENT,
                lose_on_restart: false,
                restarts: 0,
                saves: Vec::new(),
                restarts_at_save: Vec::new(),
            }
        }
    }

    impl LivePorts for Ports {
        fn begin_apply(&self, values: Map<String, Value>) -> Result<PendingApply, ApplyError> {
            self.sends.set(self.sends.get() + 1);
            self.channel.begin_apply(values)
        }
        async fn restart_media(&mut self, mode: OutputMode) -> anyhow::Result<()> {
            if self.lose_on_restart {
                self.current.set(false);
            } else {
                self.mode = mode;
                self.restarts += 1;
            }
            Ok(())
        }
        async fn save(&mut self, result: &LiveResult) -> anyhow::Result<()> {
            self.saves.push(result.clone());
            self.restarts_at_save.push(self.restarts);
            Ok(())
        }
        fn current(&self) -> bool {
            self.current.get()
        }
    }

    fn context(capture: LiveCapture, version: u32) -> LiveContext {
        LiveContext {
            capture,
            current: CURRENT,
            display: None,
            producer_version: Some(version),
        }
    }

    fn rate(context: LiveContext, fps: u32, live: bool) -> Result<PreparedLive, LiveFailure> {
        let values = Map::from_iter([("display.fps".into(), json!(fps))]);
        let destinations = if live {
            BTreeMap::from([("display.fps".into(), Destination::Standard { scope: None })])
        } else {
            BTreeMap::new()
        };
        PreparedLive::new(context, values, destinations, false)
    }

    fn poll<T>(future: Pin<&mut impl Future<Output = T>>) -> Poll<T> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    fn finish<T>(mut future: Pin<&mut impl Future<Output = T>>) -> T {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            if let Poll::Ready(result) = poll(future.as_mut()) {
                return result;
            }
            assert!(Instant::now() < until, "transaction did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[tokio::test]
    async fn live_transaction_preflight_refuses_before_sending_or_saving() {
        for (capture, version, live, fps, layer) in [
            (LiveCapture::Gamescope, 2, false, 30, Layer::Source),
            (LiveCapture::Gamescope, 1, true, 30, Layer::Source),
            (LiveCapture::Gamescope, 2, true, 30, Layer::Capture),
        ] {
            let mut producer = Producer::new(version);
            let mut ports = Ports::new(&producer);
            let result = match rate(context(capture, version), fps, live) {
                Ok(plan) => run(plan, &mut ports).await,
                Err(failure) => Err(failure),
            };
            let failure = result.unwrap_err();
            assert_eq!(failure.code, "live-refused");
            assert_eq!(failure.layer, Some(layer));
            assert!(failure.partial.is_none());
            assert_eq!(ports.mode, CURRENT);
            assert_eq!(ports.sends.get(), 0);
            assert!(ports.saves.is_empty());
            assert!(producer.packet(20).is_none());
        }

        let failure = PreparedLive::new(
            context(LiveCapture::Gamescope, 2),
            Map::from_iter([("display.hdr".into(), json!(true))]),
            BTreeMap::from([("display.hdr".into(), Destination::Standard { scope: None })]),
            false,
        )
        .unwrap_err();
        assert_eq!(failure.layer, Some(Layer::Source));

        for (scope, kind, value) in [
            ("machine", "number", json!(2)),
            ("game", "path", json!("/fixture")),
            ("game", "own", json!(true)),
            ("game", "command", json!("--fast")),
            ("game", "option", json!("b")),
            // An option by its label is the same option.
            ("game", "option", json!("B")),
            ("game", "held", json!("a")),
        ] {
            let mut item = json!({
                "id":"speed", "label":"Speed", "scope":scope, "kind":kind, "restart":"live"
            });
            let more = match kind {
                "own" => json!({"kind":"switch", "reach":"host"}),
                "command" => json!({"kind":"text", "format":"command"}),
                "option" | "held" => json!({"kind":"choice", "options":[
                    {"value":"a", "label":"A"}, {"value":"b", "label":"B", "reach":"host"}],
                    "value": if kind == "held" { "b" } else { "a" }}),
                _ => json!({}),
            };
            item.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            let page = serde_json::from_value(json!({"sections":[
                {"id":"play", "surface":"overlay", "title":"Play", "items":[item]}]}))
            .unwrap();
            let failure = crate::host_library::prepare_live_page(
                &page,
                context(LiveCapture::Gamescope, 2),
                true,
                Map::from_iter([("speed".into(), value.clone())]),
            )
            .unwrap_err();
            assert_eq!(failure.code, "owner-only", "{kind}");
            let item = serde_json::from_value(item).unwrap();
            let failure = PreparedLive::new(
                context(LiveCapture::Gamescope, 2),
                Map::from_iter([("speed".into(), value)]),
                BTreeMap::from([("speed".into(), Destination::Item(Box::new(item)))]),
                true,
            )
            .unwrap_err();
            assert_eq!(failure.code, "owner-only");
        }
    }

    #[tokio::test]
    async fn live_transaction_uses_the_registry_and_saves_only_applied_keys() {
        let page = serde_json::from_value(json!({
            "sections": [{"id":"play","surface":"overlay","title":"Play","items":[
                {"id":"speed","label":"Speed","kind":"number","min":1,"max":4,
                 "scope":"game_on_device","restart":"live"},
                {"id":"other","label":"Other","kind":"number","scope":"game","restart":"live"}
            ]}]
        }))
        .unwrap();
        let mut producer = Producer::new(2);
        let mut ports = Ports::new(&producer);
        let prepare = || {
            crate::host_library::prepare_live_page(
                &page,
                context(LiveCapture::Gamescope, 2),
                true,
                json!({"speed":2,"other":1}).as_object().unwrap().clone(),
            )
            .unwrap()
        };
        let plan = prepare();
        assert_eq!(plan.destinations().len(), 2);
        let result;
        {
            let mut transaction = pin!(run(plan, &mut ports));
            assert!(poll(transaction.as_mut()).is_pending());
            let packet = producer.packet(2000).unwrap();
            assert_eq!(packet["values"], json!({"speed":2,"other":1}));
            producer.send(json!({
                "type":"settings.applied","id":packet["id"],
                "applied":{"display.fps":30,"display.hdr":true},
                "values":{"speed":2,"other":"wrong type","extra":4},
                "refused":{"extra":"ignored"}
            }));
            let error = finish(transaction).unwrap_err();
            assert_eq!(error.layer, Some(Layer::Game));
            assert_eq!(error.code, "live-refused");
            result = *error.partial.unwrap();
        }
        assert_eq!(serde_json::to_value(&result.applied).unwrap(), json!({}));
        assert_eq!(json!(result.values), json!({"speed":2}));
        assert_eq!(json!(result.refused), json!({"other":""}));
        assert_eq!(ports.saves, [result]);
        assert_eq!(ports.mode, CURRENT);
    }

    #[tokio::test]
    async fn live_transaction_owner_local_applies_without_media_and_fences_teardown() {
        let mut producer = Producer::new(2);
        let mut ports = Ports::new(&producer);
        let mut concurrent = Ports::new(&producer);
        let plan = rate(context(LiveCapture::None, 2), 30, true).unwrap();
        let generation = ports.channel.live_generation().unwrap();
        assert!(matches!(
            ports.channel.begin_apply_for(
                generation + 1,
                Map::from_iter([("display.fps".into(), json!(30))])
            ),
            Err(ApplyError::Unavailable)
        ));
        assert!(producer.packet(20).is_none());
        {
            let mut transaction = pin!(run(plan.clone(), &mut ports));
            assert!(poll(transaction.as_mut()).is_pending());
            let id = producer.packet(2000).unwrap()["id"].clone();
            assert_eq!(
                run(plan.clone(), &mut concurrent).await.unwrap_err().code,
                "busy"
            );
            producer.acknowledge(&id, 30);
            assert_eq!(finish(transaction).unwrap().applied.fps, Some(30));
        }
        assert_eq!(ports.mode, DOWNSHIFT);
        assert_eq!(ports.saves.len(), 1);

        ports.current.set(false);
        assert_eq!(
            run(plan.clone(), &mut ports).await.unwrap_err().code,
            "not-playing"
        );
        assert!(producer.packet(50).is_none());

        ports.current.set(true);
        let generation = ports.current.clone();
        {
            let mut transaction = pin!(run(plan.clone(), &mut ports));
            assert!(poll(transaction.as_mut()).is_pending());
            let id = producer.packet(2000).unwrap()["id"].clone();
            generation.set(false);
            producer.acknowledge(&id, 30);
            let failure = finish(transaction).unwrap_err();
            assert_eq!(failure.code, "not-playing");
            assert_eq!(failure.partial.unwrap().applied.fps, Some(30));
        }

        ports.current.set(true);
        ports.lose_on_restart = true;
        {
            let mut transaction = pin!(run(plan, &mut ports));
            assert!(poll(transaction.as_mut()).is_pending());
            let id = producer.packet(2000).unwrap()["id"].clone();
            producer.acknowledge(&id, 30);
            assert_eq!(finish(transaction).unwrap_err().code, "not-playing");
        }
        assert_eq!(ports.saves.len(), 1);
    }
}
