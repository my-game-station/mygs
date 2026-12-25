//! Starts an adapter on demand, shares it between concurrent calls, stops it when idle and
//! backs off after failures.
use crate::adapter::{Adapter, AdapterError, AdapterSpec, Busy, HostCalls, NoHostCalls, TimedOut};
use crate::manifest::Manifest;
use crate::protocol::{Event, Hello, hello_params};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, broadcast};

/// A built-in backend's answer to one call.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// An extension whose adapter calls are answered by host code instead of a process.
pub trait Builtin: Send + Sync {
    fn hello(&self, params: &Value) -> Hello;
    fn call(&self, method: &str, params: Value) -> BoxFuture<'_, Result<Value>>;
}

#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
enum Backend {
    Process(AdapterSpec),
    Builtin(Arc<dyn Builtin>),
}

enum Active {
    Process(Arc<Adapter>),
    Builtin(Arc<dyn Builtin>),
}

#[derive(Debug, Clone)]
pub struct Timeouts {
    /// hello, values.*, action.run, launch.plan, session.*
    pub call: Duration,
    /// library.list
    pub library: Duration,
    /// page.describe
    pub describe: Duration,
    pub idle: Duration,
    /// Doubles after each failure, up to 60 s.
    pub backoff: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(5),
            library: Duration::from_secs(60),
            describe: Duration::from_secs(10),
            idle: Duration::from_secs(600),
            backoff: Duration::from_secs(1),
        }
    }
}

const MAX_WARNINGS: usize = 64;
/// Calls that only read: after a crash the adapter is restarted once and these are retried once.
/// Job and launch methods are never retried.
pub const READ_METHODS: &[&str] = &[
    "hello",
    "library.list",
    "page.describe",
    "values.get",
    "account.get",
    "store.library",
    "store.plan_install",
    "inputs.check",
    "versions.list",
    "updates.check",
    "mods.list",
];

/// This many timeouts with no successful call between them restart the adapter.
const TIMEOUTS_TO_RESTART: u32 = 3;

#[derive(Default)]
struct State {
    adapter: Option<Arc<Adapter>>,
    hello: Option<Arc<Hello>>,
    timeouts_in_row: u32,
    failures: u32,
    retry_at: Option<Instant>,
    last_error: Option<String>,
    /// `hello` did not match the installed manifest (version, protocol): the same files fail the
    /// same way, so no adapter starts again until `stop` (install, repair, rollback, enable).
    incompatible: Option<String>,
    warnings: Vec<String>,
    /// The environments the current adapter's `hello` named.
    environments: BTreeMap<String, PathBuf>,
    /// The adapter that crashed, exited or was given up last, not one `stop` ended: a read it
    /// took down is asked again, whichever call noticed first.
    replaced: Option<std::sync::Weak<Adapter>>,
}

/// Counts one call that is not a read, until it ends or is dropped.
struct Write<'a>(&'a AtomicUsize);

impl<'a> Write<'a> {
    fn new(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Write<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What became of the adapter a call went to.
enum Lost {
    No,
    Crashed,
    /// Lost through another call.
    Replaced,
}

impl State {
    fn warn(&mut self, lines: Vec<String>) {
        for line in lines {
            if self.warnings.len() < MAX_WARNINGS && !self.warnings.contains(&line) {
                self.warnings.push(line);
            }
        }
    }

    /// Kills and forgets the current adapter, keeping its warnings.
    fn drop_adapter(&mut self) {
        if let Some(a) = self.adapter.take() {
            a.kill();
            let lines = a.take_warnings();
            self.warn(lines);
        }
        self.hello = None;
        self.timeouts_in_row = 0;
    }

    fn is_current(&self, a: &Arc<Adapter>) -> bool {
        self.adapter.as_ref().is_some_and(|c| Arc::ptr_eq(c, a))
    }

    fn recovered(&mut self) {
        self.failures = 0;
        self.retry_at = None;
        self.last_error = None;
    }

    /// Drops the current adapter; the reads waiting on it are asked again.
    fn lose_adapter(&mut self) {
        self.replaced = self.adapter.as_ref().map(Arc::downgrade);
        self.drop_adapter();
    }

    fn failed(&mut self, e: &anyhow::Error, backoff: Duration) {
        self.failures += 1;
        let factor = 1u32 << (self.failures - 1).min(6);
        let delay = (backoff * factor).min(Duration::from_secs(60));
        self.retry_at = Some(Instant::now() + delay);
        self.last_error = Some(format!("{e:#}"));
    }
}

pub struct Supervisor {
    backend: Backend,
    manifest: Manifest,
    timeouts: Timeouts,
    host_calls: Arc<dyn HostCalls>,
    /// Held only to start or look up the adapter and to record an outcome, never across a call.
    state: Mutex<State>,
    /// The one sender, cloned into every spawn, so subscribers survive restarts.
    events: broadcast::Sender<Event>,
    holds: AtomicUsize,
    in_flight: AtomicUsize,
    /// Those of them that are not `READ_METHODS`: they are never sent twice.
    writes: AtomicUsize,
    last_call_end: std::sync::Mutex<Instant>,
    /// Sent in `hello`; the host adds it to protocol 3 launch and job params.
    device: Option<crate::protocol3::DeviceFacts>,
    /// Sent in `hello` when not empty: each declared environment key to its compatibility root.
    environments: std::sync::Mutex<BTreeMap<String, PathBuf>>,
}

/// While a `Hold` lives the adapter is never reaped. Dropping it releases the hold.
pub struct Hold(Arc<Supervisor>);

impl Drop for Hold {
    fn drop(&mut self) {
        if !self.0.is_builtin() {
            self.0.holds.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Counts a call in flight; also runs when the call's future is dropped.
struct InFlight<'a>(&'a Supervisor);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.touch();
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Supervisor {
    pub fn new(spec: AdapterSpec, timeouts: Timeouts, host_calls: Arc<dyn HostCalls>) -> Self {
        let manifest = spec.manifest.clone();
        Self::with_backend(Backend::Process(spec), manifest, timeouts, host_calls)
    }

    pub fn builtin(manifest: Manifest, builtin: Arc<dyn Builtin>, timeouts: Timeouts) -> Self {
        Self::with_backend(
            Backend::Builtin(builtin),
            manifest,
            timeouts,
            Arc::new(NoHostCalls),
        )
    }

    fn with_backend(
        backend: Backend,
        manifest: Manifest,
        timeouts: Timeouts,
        host_calls: Arc<dyn HostCalls>,
    ) -> Self {
        Self {
            backend,
            manifest,
            timeouts,
            host_calls,
            state: Mutex::new(State::default()),
            events: broadcast::channel(64).0,
            holds: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
            last_call_end: std::sync::Mutex::new(Instant::now()),
            device: None,
            environments: Default::default(),
        }
    }

    fn is_builtin(&self) -> bool {
        matches!(&self.backend, Backend::Builtin(_))
    }

    pub fn with_device(mut self, device: Option<crate::protocol3::DeviceFacts>) -> Self {
        self.device = device;
        self
    }

    pub fn with_environments(self, environments: BTreeMap<String, PathBuf>) -> Self {
        self.set_environments(environments);
        self
    }

    /// From the next start on, `hello` names `environments`. A running adapter that got
    /// others is restarted by the next call made with no call in flight and no `Hold` alive,
    /// so a running job or game keeps its adapter.
    pub fn set_environments(&self, environments: BTreeMap<String, PathBuf>) {
        *self.environments.lock().unwrap_or_else(|e| e.into_inner()) = environments;
    }

    pub fn environments(&self) -> BTreeMap<String, PathBuf> {
        self.environments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn device(&self) -> Option<&crate::protocol3::DeviceFacts> {
        self.device.as_ref()
    }

    fn hello_request(&self, environments: &BTreeMap<String, PathBuf>) -> Result<Value> {
        let mut params = hello_params();
        if let Some(device) = &self.device {
            params["device"] = serde_json::to_value(device)?;
        }
        if !environments.is_empty() {
            params["environments"] = serde_json::to_value(environments)?;
        }
        Ok(params)
    }

    fn touch(&self) {
        *self.last_call_end.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    pub async fn hello(&self) -> Result<Arc<Hello>> {
        let mut state = self.state.lock().await;
        self.ensure(&mut state).await?;
        Ok(state.hello.clone().expect("hello stored with the backend"))
    }

    /// Starts the adapter if needed (under the state lock), then calls with the lock released.
    /// A read (`READ_METHODS`) that crashes the adapter is retried once on a fresh adapter,
    /// unless the adapter had already failed before; then the backoff applies as for any call.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_within(method, params, None).await
    }

    /// `call` with the caller's timeout instead of the method's default (store methods).
    pub async fn call_within(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let retry = READ_METHODS.contains(&method).then(|| params.clone());
        let _write = retry.is_none().then(|| Write::new(&self.writes));
        let (result, lost) = self.call_once(method, params, timeout).await;
        let again = match lost {
            Lost::No => false,
            Lost::Crashed => self.restart_now().await,
            Lost::Replaced => {
                self.restart_now().await;
                true
            }
        };
        match retry {
            Some(params) if again => self.call_once(method, params, timeout).await.0,
            _ => result,
        }
    }

    /// Lifts the backoff after a first failure, so the next call starts the adapter at once.
    async fn restart_now(&self) -> bool {
        let mut state = self.state.lock().await;
        let first = state.failures == 1;
        if first {
            state.retry_at = None;
        }
        first
    }

    /// One attempt, and whether it lost its adapter.
    async fn call_once(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> (Result<Value>, Lost) {
        let (active, _in_flight) = {
            let mut state = self.state.lock().await;
            let active = match self.ensure(&mut state).await {
                Ok(a) => a,
                Err(e) => return (Err(e), Lost::No),
            };
            // Counted under the lock, so `reap_idle` never misses this call.
            self.in_flight.fetch_add(1, Ordering::SeqCst);
            (active, InFlight(self))
        };
        let timeout = timeout.unwrap_or(match method {
            "library.list" => self.timeouts.library,
            "page.describe" => self.timeouts.describe,
            _ => self.timeouts.call,
        });
        let result = match &active {
            Active::Process(adapter) => adapter.call(method, params, timeout).await,
            Active::Builtin(builtin) => {
                match tokio::time::timeout(timeout, builtin.call(method, params)).await {
                    Err(_) => Err(anyhow::Error::from(TimedOut)
                        .context(format!("adapter timed out on {method}"))),
                    Ok(result) => result,
                }
            }
        };
        let mut state = self.state.lock().await;
        let mut lost = Lost::No;
        match &active {
            Active::Process(adapter) => match &result {
                Ok(_) => {
                    if state.is_current(adapter) {
                        state.timeouts_in_row = 0;
                        state.recovered();
                    }
                }
                Err(e) if e.downcast_ref::<AdapterError>().is_some() => {}
                Err(e) if e.downcast_ref::<Busy>().is_some() => {}
                Err(e) if e.downcast_ref::<TimedOut>().is_some() => {
                    if state.is_current(adapter) {
                        state.timeouts_in_row += 1;
                        if state.timeouts_in_row >= TIMEOUTS_TO_RESTART {
                            state.lose_adapter();
                            state.failed(e, self.timeouts.backoff);
                        }
                    }
                }
                // An adapter that is no longer current was stopped or replaced: no backoff.
                Err(e) => {
                    if state.is_current(adapter) {
                        state.lose_adapter();
                        state.failed(e, self.timeouts.backoff);
                        lost = Lost::Crashed;
                    } else if state
                        .replaced
                        .as_ref()
                        .is_some_and(|old| std::ptr::eq(old.as_ptr(), Arc::as_ptr(adapter)))
                    {
                        lost = Lost::Replaced;
                    }
                }
            },
            Active::Builtin(_) => match &result {
                Ok(_) => {
                    state.timeouts_in_row = 0;
                    state.recovered();
                }
                Err(e) if e.downcast_ref::<AdapterError>().is_some() => {}
                Err(e) if e.downcast_ref::<Busy>().is_some() => {}
                Err(e) if e.downcast_ref::<TimedOut>().is_some() => {
                    state.timeouts_in_row += 1;
                    if state.timeouts_in_row >= TIMEOUTS_TO_RESTART {
                        state.hello = None;
                        state.timeouts_in_row = 0;
                        state.failed(e, self.timeouts.backoff);
                    }
                }
                // A built-in is host code and cannot crash: an ordinary error is an answer.
                Err(_) => {}
            },
        }
        (result, lost)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub fn hold(self: &Arc<Self>) -> Hold {
        if !self.is_builtin() {
            self.holds.fetch_add(1, Ordering::SeqCst);
        }
        Hold(self.clone())
    }

    /// Stops the adapter once `idle` has passed since the last call ended, with no call in
    /// flight and no `Hold` alive.
    pub async fn reap_idle(&self) {
        if self.is_builtin() {
            return;
        }
        let mut state = self.state.lock().await;
        let idle_for = self
            .last_call_end
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed();
        if state.adapter.is_some()
            && self.in_flight.load(Ordering::SeqCst) == 0
            && self.holds.load(Ordering::SeqCst) == 0
            && idle_for >= self.timeouts.idle
        {
            state.drop_adapter();
        }
    }

    /// Kills the adapter now; calls in flight fail. No backoff: the next call starts it again.
    pub async fn stop(&self) {
        if self.is_builtin() {
            return;
        }
        let mut state = self.state.lock().await;
        state.drop_adapter();
        state.incompatible = None;
    }

    /// After a call failed that nothing depends on: the next call starts at once, without the
    /// backoff. An adapter that is `stuck` in it is stopped, unless a game or a job holds it or
    /// another call than a read runs. A read that waits behind it is asked again on the next one.
    /// The caller holds one `Hold`.
    pub async fn forgive(&self, stuck: bool) {
        if self.is_builtin() {
            return;
        }
        let mut state = self.state.lock().await;
        state.retry_at = None;
        if stuck
            && self.holds.load(Ordering::SeqCst) <= 1
            && self.writes.load(Ordering::SeqCst) == 0
        {
            state.lose_adapter();
        }
    }

    /// An adapter is current and still alive.
    pub async fn running(&self) -> bool {
        if self.is_builtin() {
            return true;
        }
        self.state
            .lock()
            .await
            .adapter
            .as_ref()
            .is_some_and(|a| a.alive())
    }

    pub async fn last_error(&self) -> Option<String> {
        self.state.lock().await.last_error.clone()
    }

    /// `Hello::validate` warnings of each start plus the adapter's own, for the host to log.
    pub async fn take_warnings(&self) -> Vec<String> {
        let mut state = self.state.lock().await;
        if let Some(lines) = state.adapter.as_ref().map(|a| a.take_warnings()) {
            state.warn(lines);
        }
        std::mem::take(&mut state.warnings)
    }

    /// The current backend, started (and said hello to) if there is none.
    async fn ensure(&self, state: &mut State) -> Result<Active> {
        match &self.backend {
            Backend::Process(spec) => Ok(Active::Process(self.ensure_process(state, spec).await?)),
            Backend::Builtin(builtin) => {
                self.ensure_builtin(state, builtin)?;
                Ok(Active::Builtin(builtin.clone()))
            }
        }
    }

    /// The current adapter process, started if there is none.
    async fn ensure_process(&self, state: &mut State, spec: &AdapterSpec) -> Result<Arc<Adapter>> {
        let environments = self.environments();
        if state.adapter.is_some()
            && state.environments != environments
            && self.in_flight.load(Ordering::SeqCst) == 0
            && self.holds.load(Ordering::SeqCst) == 0
        {
            state.drop_adapter();
        }
        if let Some(a) = &state.adapter {
            if a.alive() {
                return Ok(a.clone());
            }
            // It exited while idle: a failure like a crash, restarted at once the first time.
            state.lose_adapter();
            state.failed(&anyhow!("adapter exited"), self.timeouts.backoff);
            if state.failures == 1 {
                state.retry_at = None;
            }
        }
        if let Some(e) = &state.incompatible {
            bail!("{e}");
        }
        if let Some(at) = state.retry_at
            && Instant::now() < at
        {
            bail!(
                "adapter restarting after an error: {}",
                state.last_error.as_deref().unwrap_or("unknown")
            );
        }
        let started = async {
            let a = Adapter::spawn(spec, self.events.clone(), self.host_calls.clone())?;
            let params = self.hello_request(&environments)?;
            let v = a.call("hello", params, self.timeouts.call).await?;
            let h: Hello = serde_json::from_value(v)?;
            let warnings = h.validate(&spec.manifest).map_err(|e| {
                a.kill();
                Incompatible(format!("{e:#}"))
            })?;
            Ok::<_, anyhow::Error>((Arc::new(a), Arc::new(h), warnings))
        }
        .await;
        match started {
            Ok((a, h, warnings)) => {
                state.warn(warnings);
                state.adapter = Some(a.clone());
                state.hello = Some(h);
                state.environments = environments;
                state.timeouts_in_row = 0;
                state.recovered();
                self.touch();
                Ok(a)
            }
            Err(e) => {
                state.failed(&e, self.timeouts.backoff);
                if let Some(Incompatible(text)) = e.downcast_ref::<Incompatible>() {
                    state.incompatible = Some(text.clone());
                }
                Err(e)
            }
        }
    }

    /// The current built-in's hello, checked against the manifest like an adapter's.
    fn ensure_builtin(&self, state: &mut State, builtin: &Arc<dyn Builtin>) -> Result<()> {
        if state.hello.is_some() {
            return Ok(());
        }
        if let Some(e) = &state.incompatible {
            bail!("{e}");
        }
        if let Some(at) = state.retry_at
            && Instant::now() < at
        {
            bail!(
                "adapter restarting after an error: {}",
                state.last_error.as_deref().unwrap_or("unknown")
            );
        }
        let environments = self.environments();
        let params = self.hello_request(&environments)?;
        let h = builtin.hello(&params);
        let warnings = match h.validate(&self.manifest) {
            Ok(warnings) => warnings,
            Err(e) => {
                let e = anyhow::Error::new(Incompatible(format!("{e:#}")));
                state.failed(&e, self.timeouts.backoff);
                if let Some(Incompatible(text)) = e.downcast_ref::<Incompatible>() {
                    state.incompatible = Some(text.clone());
                }
                return Err(e);
            }
        };
        state.warn(warnings);
        state.hello = Some(Arc::new(h));
        state.environments = environments;
        state.timeouts_in_row = 0;
        state.recovered();
        self.touch();
        Ok(())
    }
}

/// `hello` was answered but does not fit the installed manifest.
#[derive(Debug)]
struct Incompatible(String);

impl std::fmt::Display for Incompatible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Incompatible {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::AdapterError;
    use crate::manifest::Manifest;
    use serde_json::json;

    const TEST_MANIFEST: &str = r#"
id = "builtin"
name = "Builtin"
version = "1.0.0"
license = "MIT"
protocol = 3
roles = ["launcher"]
adapter = "bin/adapter"

[assets]
icon = "i.png"
logo = "l.png"
badge = "b.svg"

[install.release]
asset = "x-{version}.tar.zst"
sha256_asset = "{asset}.sha256"
"#;

    fn hello(protocol: u32, roles: &[&str]) -> Hello {
        Hello {
            protocol,
            version: "1.0.0".into(),
            roles: roles.iter().map(|r| r.to_string()).collect(),
            features: Vec::new(),
            controllers: Vec::new(),
            metrics: Vec::new(),
            store: None,
        }
    }

    struct FakeBuiltin {
        hello: Hello,
    }

    impl Builtin for FakeBuiltin {
        fn hello(&self, _params: &Value) -> Hello {
            self.hello.clone()
        }

        fn call(&self, method: &str, params: Value) -> BoxFuture<'_, Result<Value>> {
            let reply = match method {
                "echo" => Ok(params),
                "hang" => return Box::pin(std::future::pending()),
                _ => Err(anyhow::Error::from(AdapterError {
                    code: "unknown-method".into(),
                    message: format!("unknown method {method}"),
                })),
            };
            Box::pin(async move { reply })
        }
    }

    #[tokio::test]
    async fn a_builtin_answers_hello_and_calls() {
        let manifest = Manifest::parse(TEST_MANIFEST).unwrap();
        let builtin = Arc::new(FakeBuiltin {
            hello: hello(3, &["launcher"]),
        });
        let s = Arc::new(Supervisor::builtin(manifest, builtin, Timeouts::default()));
        let h = s.hello().await.unwrap();
        assert_eq!(h.protocol, 3);
        assert_eq!(h.roles, vec!["launcher".to_string()]);
        assert_eq!(s.manifest().id, "builtin");
        assert_eq!(
            s.call("echo", json!({"x": 1})).await.unwrap(),
            json!({"x": 1})
        );
        assert!(s.running().await);
        let mut events = s.subscribe();
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        let hold = s.hold();
        s.reap_idle().await;
        s.stop().await;
        assert!(s.running().await);
        assert_eq!(
            s.call("echo", json!({"y": 2})).await.unwrap(),
            json!({"y": 2})
        );
        drop(hold);
    }

    #[tokio::test]
    async fn a_builtin_unknown_method_is_unknown_method() {
        let manifest = Manifest::parse(TEST_MANIFEST).unwrap();
        let builtin = Arc::new(FakeBuiltin {
            hello: hello(3, &["launcher"]),
        });
        let s = Supervisor::builtin(manifest, builtin, Timeouts::default());
        let e = s.call("no.such", json!({})).await.unwrap_err();
        let adapter_error = e.downcast_ref::<AdapterError>().expect("adapter error");
        assert_eq!(adapter_error.code, "unknown-method");
        assert!(s.call("echo", json!({"ok": true})).await.is_ok());
    }

    #[tokio::test]
    async fn a_builtin_hello_must_match_the_manifest() {
        let manifest = Manifest::parse(TEST_MANIFEST).unwrap();
        let wrong_role = Arc::new(FakeBuiltin {
            hello: hello(3, &["emulator"]),
        });
        let e = Supervisor::builtin(manifest.clone(), wrong_role, Timeouts::default())
            .hello()
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("role"), "{e:#}");
        let wrong_protocol = Arc::new(FakeBuiltin {
            hello: hello(2, &["launcher"]),
        });
        let e = Supervisor::builtin(manifest, wrong_protocol, Timeouts::default())
            .hello()
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains("protocol"), "{e:#}");
    }

    struct FlakyBuiltin {
        hello: Hello,
        calls: std::sync::atomic::AtomicU32,
    }

    impl Builtin for FlakyBuiltin {
        fn hello(&self, _params: &Value) -> Hello {
            self.hello.clone()
        }

        fn call(&self, _method: &str, params: Value) -> BoxFuture<'_, Result<Value>> {
            let result = if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(anyhow!("input file missing"))
            } else {
                Ok(params)
            };
            Box::pin(async move { result })
        }
    }

    #[tokio::test]
    async fn a_builtin_plain_error_is_an_answer_not_a_crash() {
        let manifest = Manifest::parse(TEST_MANIFEST).unwrap();
        let builtin = Arc::new(FlakyBuiltin {
            hello: hello(3, &["launcher"]),
            calls: Default::default(),
        });
        let s = Supervisor::builtin(manifest, builtin, Timeouts::default());
        let e = s.call("values.get", json!({})).await.unwrap_err();
        assert!(format!("{e:#}").contains("input file missing"), "{e:#}");
        assert_eq!(
            s.call("values.get", json!({"k": "v"})).await.unwrap(),
            json!({"k": "v"})
        );
    }

    struct CapturingBuiltin {
        hello: Hello,
        seen: std::sync::Mutex<Option<Value>>,
    }

    impl Builtin for CapturingBuiltin {
        fn hello(&self, params: &Value) -> Hello {
            *self.seen.lock().unwrap() = Some(params.clone());
            self.hello.clone()
        }

        fn call(&self, _method: &str, params: Value) -> BoxFuture<'_, Result<Value>> {
            Box::pin(async move { Ok(params) })
        }
    }

    #[tokio::test]
    async fn a_builtin_hello_sees_device_facts_and_environments() {
        let manifest = Manifest::parse(TEST_MANIFEST).unwrap();
        let builtin = Arc::new(CapturingBuiltin {
            hello: hello(3, &["launcher"]),
            seen: Default::default(),
        });
        let device = crate::protocol3::DeviceFacts {
            gpu_vendor: "nvidia".into(),
            gpu_name: "RTX 3090".into(),
            vram_mib: Some(24576),
            cpu_vendor: "AuthenticAMD".into(),
            cpu_level: "x86_64_v3".into(),
            os: "linux".into(),
            screen: Some((2560, 1440)),
        };
        let environments = BTreeMap::from([("prefix".to_string(), PathBuf::from("/games/prefix"))]);
        let s = Supervisor::builtin(manifest, builtin.clone(), Timeouts::default())
            .with_device(Some(device))
            .with_environments(environments);
        s.hello().await.unwrap();
        let params = builtin.seen.lock().unwrap().clone().expect("hello params");
        assert_eq!(params["device"]["os"], "linux");
        assert_eq!(params["device"]["gpu_vendor"], "nvidia");
        assert_eq!(params["device"]["cpu_level"], "x86_64_v3");
        assert_eq!(params["environments"]["prefix"], "/games/prefix");
        assert_eq!(params["protocol"], crate::protocol::PROTOCOL);
    }

    #[tokio::test]
    async fn a_builtin_call_times_out() {
        let manifest = Manifest::parse(TEST_MANIFEST).unwrap();
        let builtin = Arc::new(FakeBuiltin {
            hello: hello(3, &["launcher"]),
        });
        let timeouts = Timeouts {
            call: Duration::from_millis(50),
            ..Timeouts::default()
        };
        let s = Supervisor::builtin(manifest, builtin, timeouts);
        let e = s.call("hang", json!({})).await.unwrap_err();
        assert!(e.downcast_ref::<TimedOut>().is_some(), "{e:#}");
        assert!(s.running().await);
    }
}
