//! One source-owned native core, shared by short-lived game guards over private IPC.
//! A connection owns one exclusive operation lease. EOF during work drains that core.
use crate::standalone::Runtime;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    future::Future,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{Mutex, RwLock, watch},
};
const LIMIT: usize = 64 * 1024;
const IDLE: Duration = Duration::from_secs(300);
/// The Steam service port a core listens on.
pub(crate) const CORE_PORT: u16 = 57344;
tokio::task_local! {
    /// Where an acquire reports its steps while it prepares; unset everywhere else.
    static PROGRESS: tokio::sync::mpsc::UnboundedSender<Option<&'static str>>;
}
tokio::task_local! {
    /// How a warm-up's preparation is asked to give way; `None` in a launch's preparation.
    static GIVE_WAY: Option<watch::Receiver<u8>>;
}
/// A warm-up holding the slot, and how other callers ask it to give way.
struct Warm {
    app: String,
    give_way: watch::Sender<u8>,
    /// The launch stage the warm-up is in, for a launch of the same game that waits.
    stage: watch::Sender<Option<&'static str>>,
    /// A launch of this game waits for the core: the warm-up finishes even if its own
    /// caller leaves.
    launch_waits: bool,
}
impl Warm {
    fn of(app: &str) -> Self {
        Self {
            app: app.into(),
            give_way: watch::channel(0).0,
            stage: watch::channel(None).0,
            launch_waits: false,
        }
    }
}
/// Give way before the next core start: a sign-in in flight finishes, so its attempt is
/// recorded and leaves no long cooldown for the launch that waits.
const GIVE_WAY_AT_STEP: u8 = 1;
/// Give way now: the caller cannot wait for a step to end.
const GIVE_WAY_NOW: u8 = 2;
/// A warm-up starts fresh sign-ins only while this many are spare: its own two (baseline
/// and game core) and the two of a launch of another game right after it.
const WARMUP_SPARE: u32 = 4;
/// How long an acquire waits for a slot that no warm-up claims: the idle refresh, a
/// status read or a warm-up that just ended holds it for a moment. Longer than the
/// longest such hold, a refresh that times out (2 s) and then stops a slow core (up to
/// 6 s): a core kept warm must never cost a launch `coordinator_busy`.
pub(crate) const BRIEF_HOLD: Duration = Duration::from_secs(10);
/// How long a launch waits for the sign-in of another game's warm-up before that is cut. A
/// sign-in takes about 1 s; a longer one must not hold up a launch it does not serve.
const OTHER_GAME_WAIT: Duration = Duration::from_secs(2);
/// How long "playing elsewhere" is still told once the core that saw it has stopped: long
/// enough for the session monitor to explain why a game ended. Nothing asks Steam again
/// without a core, so a flag kept longer would refuse every launch until a restart.
const ELSEWHERE_HOLD: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 60 });
/// A warm-up that stopped for another request. Its own code: nothing failed.
pub(crate) fn warmup_gave_way() -> anyhow::Error {
    crate::standalone::CoreFailure("warmup_gave_way".into()).into()
}
/// Checked before each core start: a warm-up that was asked to give way starts no other.
pub(crate) fn warmup_may_continue() -> Result<()> {
    let asked = GIVE_WAY
        .try_with(|asked| asked.as_ref().is_some_and(|asked| *asked.borrow() != 0))
        .unwrap_or(false);
    if asked {
        return Err(warmup_gave_way());
    }
    Ok(())
}
/// Whether the preparation running here is a warm-up's, not a launch's.
pub(crate) fn in_warmup() -> bool {
    GIVE_WAY.try_with(Option::is_some).unwrap_or(false)
}
fn warming(state: &Shared) -> std::sync::MutexGuard<'_, Option<Warm>> {
    state.warm.lock().unwrap_or_else(|e| e.into_inner())
}
/// Ends the warm-up's claim before its slot is released.
struct WarmEnded<'a>(&'a Shared);
impl Drop for WarmEnded<'_> {
    fn drop(&mut self) {
        *warming(self.0) = None;
    }
}
fn ask_to_give_way(give_way: &watch::Sender<u8>, level: u8) {
    give_way.send_if_modified(|asked| {
        let raise = *asked < level;
        if raise {
            *asked = level;
        }
        raise
    });
}
async fn asked_to_give_way_now(give_way: &mut watch::Receiver<u8>) {
    if give_way
        .wait_for(|asked| *asked >= GIVE_WAY_NOW)
        .await
        .is_err()
    {
        std::future::pending::<()>().await;
    }
}
/// The slot for a caller that is not a lease, once a warm-up holding it has given way:
/// first at its next step, then at once. `None` when no warm-up holds the slot or it did
/// not let go in time. The caller's own wait is 12 s, and a warm-up that is cut may take
/// 6 s to stop its core.
async fn after_warmup(state: &Shared) -> Option<tokio::sync::MutexGuard<'_, Slot>> {
    let give_way = warming(state).as_ref()?.give_way.clone();
    ask_to_give_way(&give_way, GIVE_WAY_AT_STEP);
    if let Ok(slot) = tokio::time::timeout(Duration::from_secs(4), state.slot.lock()).await {
        return Some(slot);
    }
    ask_to_give_way(&give_way, GIVE_WAY_NOW);
    tokio::time::timeout(Duration::from_secs(7), state.slot.lock())
        .await
        .ok()
}
/// The slot for a caller that stops the core (quiescent, stop-account) and finds it
/// taken. A core kept warm is refreshed each second, and one that stalls is
/// stopped by that refresh or by a status read: those holds are waited out, so Play
/// through Steam is not refused because of them. A game being played is not waited for.
async fn slot_to_stop(state: &Shared) -> Option<tokio::sync::MutexGuard<'_, Slot>> {
    if warming(state).is_some() {
        return after_warmup(state).await;
    }
    {
        let seen = state.status.read().await;
        // Only a lease reads as leased and signed in at once.
        if seen.1["active_lease"] == true && seen.1["authenticated"] == true {
            return None;
        }
    }
    tokio::time::timeout(Duration::from_secs(8), state.slot.lock())
        .await
        .ok()
}
/// Counts a launch that waits for the slot, for as long as it waits.
struct LaunchWaits<'a>(&'a std::sync::atomic::AtomicUsize);
impl Drop for LaunchWaits<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
/// Takes the slot when it is free. A warm-up claims it under the same lock, so a caller
/// that finds the slot taken also finds the claim.
fn take_slot<'a>(
    state: &'a Shared,
    warm_app: Option<&str>,
) -> Option<tokio::sync::MutexGuard<'a, Slot>> {
    let mut warm = warming(state);
    let slot = state.slot.try_lock().ok()?;
    if let Some(app) = warm_app {
        *warm = Some(Warm::of(app));
    }
    Some(slot)
}
/// What an acquire that finds a warm-up on the slot asks of it. The same game: the
/// warm-up runs to its end, and a launch takes its core. Another game: the newest request
/// wins, so the warm-up stops before its next core start. `None` when no warm-up holds
/// the slot; otherwise the warm-up's stage, for a launch of the same game.
fn meet_warmup(
    state: &Shared,
    app: Option<&str>,
    launch: bool,
) -> Option<Option<watch::Receiver<Option<&'static str>>>> {
    let mut warm = warming(state);
    let warm = warm.as_mut()?;
    if app != Some(warm.app.as_str()) {
        ask_to_give_way(&warm.give_way, GIVE_WAY_AT_STEP);
        return Some(None);
    }
    warm.launch_waits |= launch;
    // Whoever asked it to stop at its next step, this game is wanted again.
    warm.give_way.send_if_modified(|asked| {
        let at_step = *asked == GIVE_WAY_AT_STEP;
        if at_step {
            *asked = 0;
        }
        at_step
    });
    Some(launch.then(|| warm.stage.subscribe()))
}
/// How to ask the warm-up that holds the slot to give way, when it is another game's.
fn other_warm_up(state: &Shared, app: Option<&str>) -> Option<watch::Sender<u8>> {
    warming(state)
        .as_ref()
        .filter(|warm| app != Some(warm.app.as_str()))
        .map(|warm| warm.give_way.clone())
}
/// The slot for an acquire that finds it taken. Behind a warm-up it waits for the warm-up
/// (see `meet_warmup`): a launch never fails because of one, and while its own game warms
/// it is told the stages the warm-up goes through. Behind nothing that claims the slot it
/// waits a moment. `None` when a lease holds the slot or the caller went away.
async fn slot_when_free<'a>(
    state: &'a Shared,
    request: &Value,
    read: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    write: &mut tokio::net::unix::OwnedWriteHalf,
    stopping: &mut watch::Receiver<bool>,
    caller: &crate::core_process::Observation,
) -> Option<tokio::sync::MutexGuard<'a, Slot>> {
    let app = request["payload"]["appId"].as_str();
    let launch = request["payload"]["warmup"] != true;
    let wants_progress = request["payload"]["progress"] == true;
    let _waiting = launch.then(|| {
        state.launches_waiting.fetch_add(1, Ordering::AcqRel);
        LaunchWaits(&state.launches_waiting)
    });
    let mut stage = loop {
        if let Some(stage) = meet_warmup(state, app, launch) {
            break stage.filter(|_| wants_progress);
        }
        match tokio::time::timeout(BRIEF_HOLD, state.slot.lock()).await {
            Ok(slot) => return Some(slot),
            // A warm-up that claimed the slot meanwhile is waited for like any other.
            Err(_) if warming(state).is_none() => return None,
            Err(_) => {}
        }
    };
    if let Some(stage) = stage.as_mut() {
        // The stage the warm-up is in now is told once, then each change.
        stage.mark_changed();
    }
    let other_game = launch.then(|| other_warm_up(state, app)).flatten();
    let cut = tokio::time::sleep(OTHER_GAME_WAIT);
    tokio::pin!(cut);
    let mut cuts = other_game.is_some();
    let slot = state.slot.lock();
    tokio::pin!(slot);
    let mut alive = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            slot=&mut slot=>return Some(slot),
            _=&mut cut, if cuts=>{
                cuts = false;
                if let Some(give_way) = &other_game {
                    ask_to_give_way(give_way, GIVE_WAY_NOW);
                }
            }
            changed=async { stage.as_mut().unwrap().changed().await }, if stage.is_some()=>{
                match changed {
                    Ok(()) => {
                        let now = *stage.as_mut().unwrap().borrow_and_update();
                        if now.is_some() {
                            send_progress(write, now).await;
                        }
                    }
                    Err(_) => stage = None,
                }
            }
            _=alive.tick()=>{
                if wants_progress {
                    send_progress(write, None).await;
                }
            }
            _=stopping.changed()=>return None,
            _=caller_lost(caller)=>return None,
            _=read.fill_buf()=>return None,
        }
    }
}
/// Tells the lease caller that preparation entered a launch stage.
pub(crate) fn progress(stage: &'static str) {
    let _ = PROGRESS.try_with(|steps| steps.send(Some(stage)));
}
/// Tells the lease caller that preparation is still moving, so its wait starts again.
pub(crate) fn progress_alive() {
    let _ = PROGRESS.try_with(|steps| steps.send(None));
}
/// A progress line has no `id` and no `ok`, so no caller can read it as a reply.
async fn send_progress<W: tokio::io::AsyncWrite + Unpin>(write: &mut W, stage: Option<&str>) {
    let mut bytes = json!({"progress": stage.map_or(json!({}), |stage| json!({"stage": stage}))})
        .to_string()
        .into_bytes();
    bytes.push(b'\n');
    // A caller that stopped reading is noticed by the lease itself.
    let _ = tokio::time::timeout(Duration::from_secs(2), write.write_all(&bytes)).await;
}
type Starting<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;
trait Starter: Send + Sync {
    /// Whether the official client runs: a core kept warm beside it is stopped. An input
    /// of the starter so tests do not read this machine's processes.
    fn official_client_running(&self) -> bool {
        false
    }
    /// The core's service port, and the runtime directory of the global core lock: inputs so
    /// tests do not meet this machine's Steam.
    fn core_port(&self) -> u16 {
        CORE_PORT
    }
    fn runtime_directory(&self) -> Option<PathBuf> {
        mygs_library::home::get().runtime.clone()
    }
    fn validate(&self, _app: &str, _account: &str) -> Result<()> {
        Ok(())
    }
    fn reference_plan(
        &self,
        _app: &str,
        _account: &str,
        mapping: Option<&crate::core_reference::ReferenceMapping>,
    ) -> Result<Option<crate::core_reference::ReferencePlan>> {
        ensure!(
            mapping.is_none(),
            "Protected Steam references are unavailable"
        );
        Ok(None)
    }
    fn start_reference<'a>(
        &'a self,
        app: &'a str,
        account: &'a str,
        target: &'a mut Option<Runtime>,
        reference: &'a mut Option<crate::core_reference::ReferencePlan>,
    ) -> Starting<'a> {
        if reference.is_some() {
            return Box::pin(async { anyhow::bail!("Protected Steam references are unavailable") });
        }
        self.start(app, account, target)
    }
    fn start<'a>(
        &'a self,
        app: &'a str,
        account: &'a str,
        target: &'a mut Option<Runtime>,
    ) -> Starting<'a>;
}
fn plan_reference(
    root: &Path,
    config: &crate::standalone::RuntimeConfig,
    app: &str,
    account: &str,
    mapping: &crate::core_reference::ReferenceMapping,
    launch: bool,
) -> Result<Option<crate::core_reference::ReferencePlan>> {
    let id = app.parse()?;
    let cached = crate::appinfo::read_apps(&config.root, &std::collections::BTreeSet::from([id]));
    let has_rules = cached.is_ok_and(|apps| {
        apps.get(&id)
            .and_then(|app| app.get("ufs"))
            .and_then(Value::as_object)
            .is_some_and(|ufs| !ufs.is_empty())
    });
    if !has_rules {
        // A cold cache may be filled by sign-in. Only the authenticated core can
        // confirm Cloud is disabled. If enabled, Retry can use the refreshed rules.
        return Ok(None);
    }
    if launch {
        crate::core_reference::ReferencePlan::build(root, config, app, account, mapping).map(Some)
    } else {
        crate::core_reference::ReferencePlan::inspect(root, config, app, account, mapping).map(Some)
    }
}
struct AccountStarter(PathBuf);
impl Starter for AccountStarter {
    fn official_client_running(&self) -> bool {
        crate::client::running()
    }
    fn validate(&self, app: &str, account: &str) -> Result<()> {
        crate::consent::ensure_account_acknowledged(&self.0, account)?;
        let config = crate::standalone::RuntimeConfig::from_env()?;
        crate::standalone::package::require_payload(&config)?;
        config.for_account_for_app(account, app)?;
        Ok(())
    }
    fn reference_plan(
        &self,
        app: &str,
        account: &str,
        mapping: Option<&crate::core_reference::ReferenceMapping>,
    ) -> Result<Option<crate::core_reference::ReferencePlan>> {
        let Some(mapping) = mapping else {
            return Ok(None);
        };
        let config =
            crate::standalone::RuntimeConfig::from_env()?.for_account_for_app(account, app)?;
        plan_reference(&self.0, &config, app, account, mapping, true)
    }
    fn start_reference<'a>(
        &'a self,
        app: &'a str,
        account: &'a str,
        target: &'a mut Option<Runtime>,
        reference: &'a mut Option<crate::core_reference::ReferencePlan>,
    ) -> Starting<'a> {
        Box::pin(async move {
            if !crate::standalone::service_port_available() {
                return Err(
                    crate::standalone::CoreFailure("steam_service_port_busy".into()).into(),
                );
            }
            crate::consent::ensure_account_acknowledged(&self.0, account)?;
            crate::standalone::package::repair_native(self.0.clone()).await;
            mygs_library::log::stage("prepare.core_files", "checked");
            let config =
                crate::standalone::RuntimeConfig::from_env()?.for_account_for_app(account, app)?;
            crate::standalone::package::require_payload(&config)?;
            if let Some(plan) = reference.as_ref() {
                plan.revalidate()?;
            }
            mygs_library::log::stage("prepare.core_plan", "checked");
            let session = crate::credentials::load_session(&self.0)
                .await
                .map_err(|error| preparation_error("credentials", error))?;
            mygs_library::log::stage("prepare.credentials", "read");
            ensure!(
                session.steam_id == account,
                "Steam account changed during preparation"
            );
            let Some(initial) = reference.clone() else {
                return crate::standalone::start_owned_for_app_with_reference(
                    &config,
                    &self.0,
                    &session,
                    target,
                    Some(app),
                    None,
                    None,
                    None,
                )
                .await;
            };
            let binding = reference_binding(&initial)?;
            let recorded = crate::standalone::cloud::recorded_startup(
                &self.0,
                &binding,
                &initial.fingerprint,
                initial.compat_tool.is_some(),
                &initial.save_roots,
            )
            .and_then(|(startup, dependencies)| {
                let Some(ids) = dependencies else {
                    return Some(startup);
                };
                // The software the last baseline's core reported for this same plan.
                crate::core_reference::ReferencePlan::build_with_dependencies(
                    &self.0,
                    &config,
                    app,
                    account,
                    &initial.mapping(),
                    &ids,
                )
                .ok()
                .map(|plan| {
                    // Cleanup authority must reflect every final alias before spawn yields.
                    *reference = Some(plan);
                    startup
                })
            });
            let mut stages = AccountStages {
                source: &self.0,
                config: &config,
                session: &session,
                app,
                account,
                initial,
                binding,
                target,
                reference,
            };
            start_reference_stages(&mut stages, recorded).await
        })
    }
    fn start<'a>(
        &'a self,
        app: &'a str,
        account: &'a str,
        target: &'a mut Option<Runtime>,
    ) -> Starting<'a> {
        Box::pin(async move {
            if !crate::standalone::service_port_available() {
                return Err(
                    crate::standalone::CoreFailure("steam_service_port_busy".into()).into(),
                );
            }
            crate::consent::ensure_account_acknowledged(&self.0, account)?;
            crate::standalone::package::repair_native(self.0.clone()).await;
            crate::standalone::package::require_payload(
                &crate::standalone::RuntimeConfig::from_env()?,
            )?;
            let session = crate::credentials::load_session(&self.0).await?;
            ensure!(
                session.steam_id == account,
                "Steam account changed during preparation"
            );
            let config =
                crate::standalone::RuntimeConfig::from_env()?.for_account_for_app(account, app)?;
            crate::standalone::start_owned_for_app(&config, &self.0, &session, target, Some(app))
                .await
        })
    }
}
/// Whether the next launch of this mapping would still record its Cloud baseline (the
/// two-start path). Local reads only; `false` when the game has no protected Cloud view.
pub(crate) fn baseline_missing(
    root: &Path,
    app: &str,
    account: &str,
    mapping: &crate::core_reference::ReferenceMapping,
) -> bool {
    let Ok(config) = crate::standalone::RuntimeConfig::from_env()
        .and_then(|config| config.for_account_for_app(account, app))
    else {
        return false;
    };
    baseline_missing_with(root, &config, app, account, mapping)
}
fn baseline_missing_with(
    root: &Path,
    config: &crate::standalone::RuntimeConfig,
    app: &str,
    account: &str,
    mapping: &crate::core_reference::ReferenceMapping,
) -> bool {
    let plan = match plan_reference(root, config, app, account, mapping, false) {
        Ok(Some(plan)) => plan,
        // A save folder the game has not made yet: no baseline can exist for it.
        Err(error) if error.to_string() == "cloud_save_root_missing" => return true,
        _ => return false,
    };
    reference_binding(&plan).is_ok_and(|binding| {
        crate::standalone::cloud::recorded_startup(
            root,
            &binding,
            &plan.fingerprint,
            plan.compat_tool.is_some(),
            &plan.save_roots,
        )
        .is_none()
    })
}
/// The CloudBinding a reference plan's sandboxed core reports for its game.
fn reference_binding(
    plan: &crate::core_reference::ReferencePlan,
) -> Result<crate::standalone::cloud::CloudBinding> {
    let binding = crate::standalone::cloud::CloudBinding {
        backend: crate::standalone::cloud::CloudBackend::Standalone,
        app_id: plan.app_id,
        steam_id: plan.steam_id.clone(),
        content_path: plan.content_path.clone(),
        home: plan.home.clone(),
        platform: if plan.compat_data_path.is_some() {
            crate::standalone::cloud::CloudPlatform::Proton
        } else {
            crate::standalone::cloud::CloudPlatform::LinuxNative
        },
        compat_data_path: plan.compat_data_path.clone(),
    };
    binding.validate()?;
    Ok(binding)
}
type Baseline<'a> = Pin<
    Box<dyn Future<Output = Result<Option<crate::standalone::cloud::StartupProof>>> + Send + 'a>,
>;
/// The two bounded core starts of a protected launch.
trait ReferenceStages: Send {
    /// The unregistered baseline helper: start, sign in, archive both sides, stop. `None`
    /// when Steam is offline: the helper is then the session.
    fn baseline(&mut self) -> Baseline<'_>;
    /// The sandboxed core and its sign-in.
    fn sandboxed(&mut self, startup: crate::standalone::cloud::StartupProof) -> Starting<'_>;
}
/// One core start and one sign-in when the Cloud record proves the local files;
/// the two-start baseline only without a record or after local changes.
async fn start_reference_stages(
    stages: &mut dyn ReferenceStages,
    recorded: Option<crate::standalone::cloud::StartupProof>,
) -> Result<()> {
    if let Some(startup) = recorded {
        mygs_library::log::stage("prepare.baseline", "skipped=cloud_record");
        return stages.sandboxed(startup).await;
    }
    match stages.baseline().await? {
        Some(startup) => stages.sandboxed(startup).await,
        None => Ok(()),
    }
}
struct AccountStages<'a> {
    source: &'a Path,
    config: &'a crate::standalone::RuntimeConfig,
    session: &'a crate::credentials::Session,
    app: &'a str,
    account: &'a str,
    initial: crate::core_reference::ReferencePlan,
    binding: crate::standalone::cloud::CloudBinding,
    target: &'a mut Option<Runtime>,
    reference: &'a mut Option<crate::core_reference::ReferencePlan>,
}
impl ReferenceStages for AccountStages<'_> {
    fn baseline(&mut self) -> Baseline<'_> {
        Box::pin(async move {
            let (app, account) = (self.app, self.account);
            let plan = &self.initial;
            // An unregistered helper can read and archive both independent versions.
            // No writable registered view may exist until their fresh equality is proven.
            let mounts = plan.baseline_bubblewrap_args().map_err(|error| {
                crate::standalone::cloud::setup_failed("reference_prepare", error)
            })?;
            crate::standalone::start_owned_for_app_with_reference(
                self.config,
                self.source,
                self.session,
                self.target,
                Some(app),
                None,
                None,
                mounts,
            )
            .await?;
            if self.target.as_ref().is_some_and(Runtime::is_offline) {
                // Steam is unreachable: no Cloud baseline or protected view can be proven.
                // The baseline core is the session and Cloud stays local.
                *self.reference = None;
                return Ok(None);
            }
            plan.revalidate().map_err(|error| {
                crate::standalone::cloud::setup_failed("startup_revalidate", error)
            })?;
            let runtime = self
                .target
                .as_mut()
                .context("Steam baseline helper unavailable")?;
            let binding = runtime.cloud_binding(
                app.parse()?,
                plan.content_path.clone(),
                self.binding.platform,
                plan.compat_data_path.clone(),
            )?;
            if plan.compat_tool.is_some() {
                let started = Instant::now();
                let enriched = enrich_software_plan(
                    self.source,
                    self.config,
                    app,
                    account,
                    runtime,
                    &binding,
                    plan,
                )
                .await;
                mygs_library::log::stage_with_duration(
                    "prepare.compatibility_queries",
                    if enriched.is_ok() {
                        "complete"
                    } else {
                        "failed"
                    },
                    started.elapsed(),
                );
                let enriched = enriched.map_err(|error| {
                    crate::standalone::cloud::setup_failed("reference_software", error)
                })?;
                // Cleanup authority must reflect every final alias before prepare/spawn yields.
                *self.reference = Some(enriched);
            }
            let current = self.reference.as_ref().unwrap();
            let archive = runtime.cloud_archive(&binding).await.map_err(|error| {
                crate::standalone::cloud::setup_failed("startup_archive", error)
            })?;
            current.revalidate().map_err(|error| {
                crate::standalone::cloud::setup_failed("startup_revalidate", error)
            })?;
            // Differing sides are preserved here and decided after sign-in from the
            // Cloud record; only an unverified archive stops the launch.
            let startup = crate::standalone::cloud::StartupProof::capture(&archive, &binding)
                .map_err(|error| {
                    crate::standalone::cloud::setup_failed("startup_manifest", error)
                })?;
            // The next launch of this plan may prove its local side from the record.
            if let Err(error) = crate::standalone::cloud::save_startup_rules_from(
                self.source,
                &self.binding,
                &plan.fingerprint,
                plan.compat_tool
                    .is_some()
                    .then(|| current.dependencies().to_vec()),
                &startup,
            ) {
                mygs_library::log::line(
                    "steam",
                    &format!("Cloud startup rules not saved: {error:#}"),
                );
            }
            if let Err(error) = crate::standalone::cloud::record_equal_baseline(
                self.source,
                &self.binding,
                &startup,
            ) {
                mygs_library::log::line(
                    "steam",
                    &format!("Cloud record of an equal baseline not written: {error:#}"),
                );
            }
            // Keep the cleanup owner populated across this await and every cancellation.
            ensure!(
                self.target.as_mut().unwrap().stop().await,
                "Owned Steam baseline cleanup is unverified"
            );
            self.target.take();
            clear_fence(self.source)?;
            Ok(Some(startup))
        })
    }
    fn sandboxed(&mut self, startup: crate::standalone::cloud::StartupProof) -> Starting<'_> {
        // The short gap after the baseline's sign-in is waited out by the start itself.
        Box::pin(async move {
            crate::standalone::start_owned_for_app_with_reference(
                self.config,
                self.source,
                self.session,
                self.target,
                Some(self.app),
                self.reference.as_ref(),
                Some(&startup),
                None,
            )
            .await
        })
    }
}
async fn enrich_software_plan(
    source: &Path,
    config: &crate::standalone::RuntimeConfig,
    app: &str,
    account: &str,
    runtime: &mut Runtime,
    binding: &crate::standalone::cloud::CloudBinding,
    initial: &crate::core_reference::ReferencePlan,
) -> Result<crate::core_reference::ReferencePlan> {
    use std::collections::BTreeSet;
    let mut queried = BTreeSet::new();
    let mut ids = BTreeSet::from([initial
        .compat_tool
        .as_ref()
        .context("selected tool unavailable")?
        .app_id]);
    let mut plan = initial.clone();
    fn read_ids(value: &Value) -> Result<Vec<u32>> {
        let items = value
            .as_array()
            .context("Software dependency metadata unavailable")?;
        ensure!(items.len() <= 32, "Software dependency limit");
        items
            .iter()
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|id| u32::try_from(id).ok())
                    .filter(|id| *id != 0)
                    .context("Software dependency metadata invalid")
            })
            .collect()
    }
    loop {
        let pending = ids
            .iter()
            .chain(
                plan.software
                    .iter()
                    .filter(|entry| !entry.shared)
                    .map(|entry| &entry.app_id),
            )
            .copied()
            .find(|id| {
                !queried.contains(id)
                    && !plan
                        .software
                        .iter()
                        .any(|entry| entry.shared && entry.app_id == *id)
            });
        let Some(id) = pending else {
            return Ok(plan);
        };
        ensure!(queried.len() < 32, "Software dependency limit");
        let info = runtime.cloud_inspect_tool(binding, id).await?;
        let content = &info["content"];
        if queried.is_empty() {
            for dependency in read_ids(&content["gameDependencies"])? {
                ids.insert(dependency);
            }
        }
        for dependency in read_ids(&content["toolDependencies"])? {
            ids.insert(dependency);
        }
        queried.insert(id);
        ensure!(
            ids.len() <= 32 && !ids.contains(&binding.app_id),
            "Software dependency metadata invalid"
        );
        plan = crate::core_reference::ReferencePlan::build_with_dependencies(
            source,
            config,
            app,
            account,
            &initial.mapping(),
            &ids.iter().copied().collect::<Vec<_>>(),
        )?;
    }
}

#[derive(Default)]
struct Slot {
    core: Option<Runtime>,
    released: Option<Instant>,
    quarantined: bool,
    content: Option<crate::installation_lease::InstallationLease>,
    app: Option<String>,
    reference: Option<crate::core_reference::ReferencePlan>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WriterFence {
    version: u8,
    app: String,
    #[serde(default)]
    survivors: Vec<crate::core_process::Observation>,
    boot: String,
    #[serde(default)]
    recoverable: bool,
}
fn boot_id() -> Result<String> {
    let value = fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned();
    ensure!(valid_boot(&value), "Host boot identity is unavailable");
    Ok(value)
}
fn valid_boot(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}
fn writer_fence(root: &Path) -> Result<Option<WriterFence>> {
    let path = root.join("core-session-writers.json");
    if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    private_file_limit(&path, 16 * 1024)?
        .take(16 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 16 * 1024, "Steam writer fence exceeds bound");
    let value: WriterFence = serde_json::from_slice(&bytes)?;
    ensure!(
        value.version == 1 && value.survivors.len() <= 128 && valid_boot(&value.boot),
        "Steam writer fence is invalid"
    );
    crate::valid_app(&value.app)?;
    ensure!(
        value.survivors.iter().all(|p| p.pid > 1 && p.birth > 0),
        "Steam writer identity is invalid"
    );
    Ok(Some(value))
}
pub(crate) fn write_fence(
    root: &Path,
    app: &str,
    survivors: &[crate::core_process::Observation],
) -> Result<()> {
    publish_fence(root, app, survivors, false)
}
fn publish_fence(
    root: &Path,
    app: &str,
    survivors: &[crate::core_process::Observation],
    recoverable: bool,
) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    ensure!(
        survivors.len() <= 128,
        "Steam writer identity set exceeds bound"
    );
    let bytes = serde_json::to_vec(&WriterFence {
        version: 1,
        app: app.into(),
        survivors: survivors.into(),
        boot: boot_id()?,
        recoverable,
    })?;
    ensure!(bytes.len() <= 16 * 1024, "Steam writer fence exceeds bound");
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(root.join("core-session-writers.json"))?;
    fs::File::open(root)?.sync_all()?;
    Ok(())
}
pub(crate) fn clear_fence(root: &Path) -> Result<()> {
    if writer_fence(root)?.is_some() {
        fs::remove_file(root.join("core-session-writers.json"))?;
        fs::File::open(root)?.sync_all()?;
    }
    Ok(())
}
struct Shared {
    slot: Mutex<Slot>,
    status: RwLock<(Instant, Value)>,
    starter: Arc<dyn Starter>,
    stop: watch::Sender<bool>,
    root: PathBuf,
    catalogues: Mutex<Vec<CatalogueRequests>>,
    idle: Duration,
    host_owned: bool,
    yielded: AtomicBool,
    warm: std::sync::Mutex<Option<Warm>>,
    /// A warm-up ended early for another reason than giving way, so its sign-in may have
    /// failed or been cut off, or a core met another session of the account: no other
    /// warm-up signs in until a launch has signed in (warm-ups never repeat a
    /// sign-in that does not work).
    warmups_off: AtomicBool,
    /// Launches that wait for the slot. A warm-up that waited beside one does not run.
    launches_waiting: std::sync::atomic::AtomicUsize,
}
type IdentityReply = tokio::sync::oneshot::Sender<Value>;
type CatalogueRequests = tokio::sync::mpsc::Sender<IdentityReply>;
pub type StatusFuture = Pin<Box<dyn Future<Output = Result<Value>> + Send>>;
pub type StatusProvider = Arc<dyn Fn() -> StatusFuture + Send + Sync>;
pub struct CatalogueRegistration(tokio::task::JoinHandle<()>);
impl Drop for CatalogueRegistration {
    fn drop(&mut self) {
        self.0.abort();
    }
}
/// Challenge a live source service over private IPC. No callback restores or signs in.
async fn catalogue_connection(
    root: &Path,
) -> Result<(
    BufReader<tokio::net::unix::OwnedReadHalf>,
    tokio::net::unix::OwnedWriteHalf,
)> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let stream = connect(root).await?;
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        write
            .write_all(
                b"{\"id\":\"register\",\"operation\":\"catalogue-register\",\"payload\":{}}\n",
            )
            .await?;
        let ack = line(&mut read)
            .await?
            .context("Steam status registration stopped")?;
        ensure!(ack["ok"] == true, "Steam status registration unavailable");
        Ok((read, write))
    })
    .await
    .context("Steam status registration timed out")?
}
pub async fn register_catalogue_status(
    root: &Path,
    provider: StatusProvider,
) -> Result<CatalogueRegistration> {
    let mut connection = Some(catalogue_connection(root).await?);
    let root = root.to_owned();
    Ok(CatalogueRegistration(tokio::spawn(async move {
        let mut backoff = Duration::from_millis(50);
        loop {
            if connection.is_none() {
                connection = catalogue_connection(&root).await.ok();
                if connection.is_none() {
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(1));
                    continue;
                }
            }
            let (mut read, mut write) = connection.take().unwrap();
            backoff = Duration::from_millis(50);
            while let Ok(Some(request)) = line(&mut read).await {
                let value = tokio::time::timeout(Duration::from_secs(2), provider())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map(filtered_identity)
                    .unwrap_or_else(|| json!({"authenticated":false}));
                if reply(&mut write, &request["id"], Ok(value)).await.is_err() {
                    break;
                }
            }
            tokio::time::sleep(backoff).await;
        }
    })))
}

fn filtered_identity(value: Value) -> Value {
    let account = value["steam_id"]
        .as_str()
        .filter(|v| v.len() == 17 && v.bytes().all(|b| b.is_ascii_digit()));
    if value["authenticated"] == true && value["playing_elsewhere"] != true && account.is_some() {
        json!({"authenticated":true,"steam_id":account})
    } else {
        json!({"authenticated":false})
    }
}
pub struct SessionCoordinator {
    owner: Option<tokio::task::JoinHandle<()>>,
    stop: Option<watch::Sender<bool>>,
    host_owned: bool,
}
fn private_root(root: &Path) -> Result<()> {
    ensure!(root.is_absolute(), "Steam session directory is invalid");
    // A pinned test never opens the owner's session socket, key or lock.
    mygs_library::home::refuse_owner_path(root)?;
    fs::create_dir_all(root)?;
    let meta = fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir()
            && !meta.file_type().is_symlink()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0,
        "Steam session directory must be private"
    );
    Ok(())
}
fn private_file(path: &Path) -> Result<fs::File> {
    private_file_limit(path, 4096)
}
fn private_file_limit(path: &Path, limit: u64) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0
            && m.len() <= limit,
        "Steam session authorization is invalid"
    );
    Ok(file)
}
fn capability(root: &Path) -> Result<String> {
    let mut value = String::new();
    private_file(&root.join("core-session.key"))?
        .take(129)
        .read_to_string(&mut value)?;
    ensure!(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "Steam session authorization is invalid"
    );
    Ok(value)
}
pub(crate) async fn connect(root: &Path) -> Result<UnixStream> {
    private_root(root)?;
    let path = root.join("core-session.sock");
    let m = fs::symlink_metadata(&path)
        .context("Steam session support is unavailable. Restart MyGS and retry")?;
    ensure!(
        m.file_type().is_socket() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "Steam session socket is invalid"
    );
    let mut stream = UnixStream::connect(path).await?;
    ensure!(
        stream.peer_cred()?.uid() == unsafe { libc::geteuid() },
        "Steam session owner is invalid"
    );
    let mut header = serde_json::to_vec(&json!({"authorization":capability(root)?}))?;
    header.push(b'\n');
    stream.write_all(&header).await?;
    header.fill(0);
    Ok(stream)
}
impl SessionCoordinator {
    pub async fn start(root: &Path) -> Result<Self> {
        Self::start_with(root, Arc::new(AccountStarter(root.into()))).await
    }
    async fn start_with(root: &Path, starter: Arc<dyn Starter>) -> Result<Self> {
        Self::start_with_idle(root, starter, IDLE).await
    }
    /// A long-lived host may promote an idle desktop broker. Active leases and
    /// quarantined writers always keep their existing owner.
    pub async fn start_host(root: &Path) -> Result<Self> {
        Self::start_host_with(root, Arc::new(AccountStarter(root.into())), IDLE).await
    }
    async fn start_host_with(
        root: &Path,
        starter: Arc<dyn Starter>,
        idle: Duration,
    ) -> Result<Self> {
        let mut coordinator = Self::start_with_role(root, starter.clone(), idle, true).await?;
        if coordinator.host_owned {
            return Ok(coordinator);
        }
        let response = query(root, "yield-host", json!({})).await;
        if response
            .as_ref()
            .is_ok_and(|value| value["yielded"] == true)
        {
            coordinator.shutdown().await;
            return Self::start_with_role(root, starter, idle, true).await;
        }
        // Joining is not promotion. Callers must check host_listener() before
        // admitting a new native lease through a desktop-owned broker.
        Ok(coordinator)
    }
    async fn start_with_idle(
        root: &Path,
        starter: Arc<dyn Starter>,
        idle: Duration,
    ) -> Result<Self> {
        Self::start_with_role(root, starter, idle, false).await
    }
    async fn start_with_role(
        root: &Path,
        starter: Arc<dyn Starter>,
        idle: Duration,
        host_owned: bool,
    ) -> Result<Self> {
        private_root(root)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root.join("core-session.lock"))?;
        let meta = lock.metadata()?;
        ensure!(
            meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "Steam session lock is invalid"
        );
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let mut joined_host = false;
            let became_owner = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    // The prior actor may finish shutdown after our first probe.
                    // Reclaim only a released kernel lock, never a live owner.
                    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0
                    {
                        return true;
                    }
                    if let Ok(Ok(ping)) = tokio::time::timeout(
                        Duration::from_millis(200),
                        query(root, "ping", json!({})),
                    )
                    .await
                    {
                        joined_host = ping["hostOwned"] == true;
                        return false;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .context("Steam session owner is starting or unavailable")?;
            if !became_owner {
                return Ok(Self {
                    owner: None,
                    stop: None,
                    host_owned: joined_host,
                });
            }
        }
        let lock = mygs_library::exclusive_lock::ExclusiveLock::held(lock);
        let socket = root.join("core-session.sock");
        if let Ok(meta) = fs::symlink_metadata(&socket) {
            ensure!(
                meta.file_type().is_socket() && meta.uid() == unsafe { libc::geteuid() },
                "Steam session socket is invalid"
            );
            fs::remove_file(&socket)?;
        }
        let mut bytes = [0u8; 32];
        ensure!(
            unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) }
                == bytes.len() as isize,
            "Steam session authorization unavailable"
        );
        let key = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        bytes.fill(0);
        let mut keyfile = tempfile::NamedTempFile::new_in(root)?;
        keyfile
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        keyfile.write_all(key.as_bytes())?;
        keyfile.as_file().sync_all()?;
        keyfile.persist(root.join("core-session.key"))?;
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        let (stop, mut stopping) = watch::channel(false);
        let prior = writer_fence(root)?;
        let content = prior
            .as_ref()
            .map(|f| crate::installation_lease::InstallationLease::acquire(root, &f.app))
            .transpose()?;
        let blocked = prior.is_some();
        let state = Arc::new(Shared {
            slot: Mutex::new(Slot {
                quarantined: blocked,
                app: prior.map(|f| f.app),
                content,
                ..Default::default()
            }),
            status: RwLock::new((
                Instant::now(),
                json!({"ready":false,"authenticated":false,"active_lease":blocked}),
            )),
            starter,
            stop: stop.clone(),
            root: root.into(),
            warm: Default::default(),
            warmups_off: AtomicBool::new(false),
            launches_waiting: Default::default(),
            catalogues: Mutex::new(Vec::new()),
            idle,
            host_owned,
            yielded: AtomicBool::new(false),
        });
        let owner = tokio::spawn(async move {
            let mut owner_lock = Some(lock);
            let mut tasks = tokio::task::JoinSet::new();
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    _=stopping.changed()=>break,
                    accepted=listener.accept()=>if let Ok((stream,_))=accepted {let state=state.clone();let key=key.clone();tasks.spawn(async move{let _=serve(stream,state,key).await;});},
                    _=interval.tick()=>maintain_idle(&state).await,
                    _=tasks.join_next(),if !tasks.is_empty()=>{},
                }
            }
            if state.yielded.load(Ordering::Acquire) {
                // The yield handler already drained all writers and fenced new
                // leases. Unlink before unlocking; old read-only callbacks must
                // never unlink or touch a replacement host's socket/fence.
                let _ = fs::remove_file(socket);
                drop(owner_lock.take());
                while tasks.join_next().await.is_some() {}
            } else {
                while tasks.join_next().await.is_some() {}
                let mut slot = state.slot.lock().await;
                drain(&mut slot, &state).await;
                let _ = fs::remove_file(socket);
            }
            drop(owner_lock.take());
        });
        Ok(Self {
            owner: Some(owner),
            stop: Some(stop),
            host_owned,
        })
    }
    pub fn host_listener(&self) -> bool {
        self.host_owned
    }
    pub fn owns_listener(&self) -> bool {
        self.owner.as_ref().is_some_and(|task| !task.is_finished())
    }
    pub async fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
        if let Some(owner) = self.owner.take() {
            let _ = owner.await;
        }
    }
}
impl Drop for SessionCoordinator {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
    }
}
async fn maintain_idle(state: &Shared) {
    let Ok(mut slot) = state.slot.try_lock() else {
        return;
    };
    let expired = slot
        .released
        .is_some_and(|time| time.elapsed() >= state.idle);
    if expired || state.starter.official_client_running() {
        drain(&mut slot, state).await;
        return;
    }
    if slot.core.is_some() && refresh(&mut slot, state, false).await.is_err() {
        drain(&mut slot, state).await;
    }
}
async fn line<R: tokio::io::AsyncRead + Unpin>(read: &mut BufReader<R>) -> Result<Option<Value>> {
    let mut bytes = Vec::new();
    loop {
        let available = read.fill_buf().await?;
        if available.is_empty() {
            return Ok(None);
        }
        let n = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |i| i + 1);
        ensure!(bytes.len() + n <= LIMIT, "Invalid Steam session request");
        bytes.extend_from_slice(&available[..n]);
        read.consume(n);
        if bytes.last() == Some(&b'\n') {
            break;
        }
    }
    Ok(Some(
        serde_json::from_slice(&bytes).context("Invalid Steam session request")?,
    ))
}
async fn reply<W: tokio::io::AsyncWrite + Unpin>(
    write: &mut W,
    id: &Value,
    result: Result<Value>,
) -> Result<()> {
    let value = match result {
        Ok(result) => json!({"id":id,"ok":true,"result":result}),
        Err(error) => {
            let code = error_code(&error);
            let mut value = json!({"id":id,"ok":false,"error":code});
            if let Some(failure) = error.downcast_ref::<crate::standalone::NativeOperationFailure>()
            {
                value["stage"] = json!(failure.stage);
                value["failure_type"] = json!(failure.kind);
                if let Some(host) = failure.provider_host() {
                    value["provider_host"] = json!(host);
                }
            }
            if let Some(failure) =
                error.downcast_ref::<crate::standalone::cloud::CloudSetupUnavailable>()
                && let Some(stage) = failure.stage()
            {
                value["stage"] = json!(stage);
            }
            if code == "signin_rate_limited"
                && let Some(seconds) = error
                    .downcast_ref::<crate::core_auth_budget::RetryAfter>()
                    .and_then(|wait| wait.seconds)
                    .filter(|seconds| *seconds <= 3600)
            {
                value["retry_after"] = json!(seconds);
            }
            value
        }
    };
    let mut bytes = serde_json::to_vec(&value)?;
    ensure!(bytes.len() < LIMIT, "Steam session response exceeds bound");
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(2), write.write_all(&bytes))
        .await
        .context("Steam session response timed out")??;
    Ok(())
}
/// A warm-up that may not run now: the core is in use or its sign-ins are needed.
fn warmup_refused() -> anyhow::Error {
    crate::standalone::CoreFailure("warmup_refused".into()).into()
}
pub(crate) fn preparation_error(stage: &'static str, error: anyhow::Error) -> anyhow::Error {
    if error_code(&error) == "coordinator_unavailable" {
        crate::standalone::NativeOperationFailure {
            stage: stage.into(),
            kind: "unavailable".into(),
            provider_host: None,
        }
        .into()
    } else {
        error
    }
}
fn error_code(error: &anyhow::Error) -> &str {
    if error.is::<crate::standalone::NativeOperationFailure>() {
        return "native_operation_failed";
    }
    if error.is::<crate::standalone::cloud::CloudSetupUnavailable>() {
        return "cloud_setup_unavailable";
    }

    if error.downcast_ref::<crate::policy::LaunchRequirement>()
        == Some(&crate::policy::LaunchRequirement::RuntimeSetup)
    {
        return "runtime_setup_required";
    }

    if error.is::<crate::core_auth_budget::SignInProgress>() {
        return "signin_in_progress";
    }
    if error.is::<crate::core_auth_budget::RetryAfter>() {
        return "signin_rate_limited";
    }
    if error.is::<crate::credentials::CredentialStoreUnavailable>() {
        return "credential_store_unavailable";
    }
    if let Some(failure) = error.downcast_ref::<crate::standalone::CoreFailure>() {
        return &failure.0;
    }
    let text = error.to_string();
    if text.contains("Restart the host") {
        "coordinator_reboot_required"
    } else if text.contains("cooling down") {
        "signin_rate_limited"
    } else if text.contains("notice") {
        "consent_required"
    } else if text.contains("rejected the saved session") {
        "signin_credentials_rejected"
    } else if text.contains("another session") {
        "signin_session_conflict"
    } else if text.contains("account storage is busy") {
        "credential_storage_busy"
    } else if text.contains("another game") || text.contains("active lease") {
        "coordinator_busy"
    } else {
        "coordinator_unavailable"
    }
}
async fn drain(slot: &mut Slot, state: &Shared) {
    // Told on from the core that saw it only: a later stop of nothing (each second beside
    // the official client) must not keep the flag young.
    let elsewhere = slot.core.is_some() && state.status.read().await.1["playing_elsewhere"] == true;
    *state.status.write().await = (
        Instant::now(),
        json!({"ready":false,"authenticated":false,"active_lease":true}),
    );
    if !matches!(writer_fence(&state.root), Ok(None))
        && let Some(runtime) = slot.core.as_mut()
    {
        let observations = runtime.writer_observations();
        let recorded = slot
            .app
            .as_deref()
            .is_some_and(|app| write_fence(&state.root, app, &observations).is_ok());
        if !recorded {
            slot.quarantined = true;
            return;
        }
    }
    if let Some(mut runtime) = slot.core.take() {
        let verified = runtime.stop().await;
        let listeners = if verified {
            leftover_listeners(state)
        } else {
            Vec::new()
        };
        if !verified || !listeners.is_empty() {
            slot.quarantined = true;
            let mut survivors = runtime.cleanup_survivors().to_vec();
            survivors.extend(listeners);
            mygs_library::log::line(
                "steam",
                &format!(
                    "Steam core drain left processes {:?} (port {} held: {}); quarantined",
                    survivors.iter().map(|p| p.pid).collect::<Vec<_>>(),
                    state.starter.core_port(),
                    verified,
                ),
            );
            if let Some(app) = slot.app.as_deref() {
                let _ = publish_fence(&state.root, app, &survivors, !survivors.is_empty());
            }
        } else if clear_fence(&state.root).is_err() {
            slot.quarantined = true;
        }
    } else if !matches!(writer_fence(&state.root), Ok(None)) {
        slot.quarantined = true;
    }
    slot.released = None;
    if !slot.quarantined
        && let Some(plan) = slot.reference.as_ref()
    {
        if plan.retire_aliases().is_err() {
            slot.quarantined = true;
        } else {
            slot.reference = None;
        }
    }
    if !slot.quarantined {
        slot.content.take();
    }
    *state.status.write().await = (
        Instant::now(),
        json!({"ready":false,"authenticated":false,"active_lease":slot.quarantined,"playing_elsewhere":elsewhere}),
    );
}
/// Listeners on the core's port that this host still runs after its core stopped: the
/// drained session's leftovers. Another program's listener (the Steam client) is not ours.
fn leftover_listeners(state: &Shared) -> Vec<crate::core_process::Observation> {
    let ours = crate::core_process::descendants(std::process::id());
    crate::core_process::listeners(state.starter.core_port())
        .into_iter()
        .filter(|pid| ours.contains(pid))
        .filter_map(crate::core_process::Observation::new)
        .collect()
}
/// After an abandoned lease (game-not-started): ends what its drain left and clears the
/// quarantine, so the next launch starts a fresh core without a host restart. Skipped while a
/// lease, a warm-up or a job holds the slot, or a core is kept warm in it.
async fn reset(state: &Shared) -> bool {
    let Ok(mut slot) = state.slot.try_lock() else {
        return false;
    };
    if slot.core.is_some() || !slot.quarantined {
        return false;
    }
    let survivors = writer_fence(&state.root)
        .ok()
        .flatten()
        .map(|fence| fence.survivors)
        .unwrap_or_default();
    let ended = tokio::task::spawn_blocking(move || crate::core_process::end(&survivors))
        .await
        .unwrap_or(false);
    let recovered = recover_fence(&mut slot, state);
    mygs_library::log::line(
        "steam",
        &format!(
            "Steam core reset after a game that did not start: leftovers ended={ended} recovered={}",
            match &recovered {
                Ok(()) => "yes".into(),
                Err(error) => format!("no ({error:#})"),
            }
        ),
    );
    if recovered.is_ok() {
        *state.status.write().await = (
            Instant::now(),
            json!({"ready":false,"authenticated":false,"active_lease":false}),
        );
    }
    recovered.is_ok()
}
fn native_writers_absent(fence: &WriterFence, starter: &dyn Starter) -> bool {
    if boot_id().is_ok_and(|current| current != fence.boot) {
        return true;
    }
    if !fence.recoverable || fence.survivors.is_empty() {
        return false;
    }
    if fence
        .survivors
        .iter()
        .any(crate::core_process::Observation::alive)
    {
        return false;
    }
    let Some(runtime) = starter.runtime_directory() else {
        return false;
    };
    let Ok(_lock) = crate::core_login_state::global_lock(&runtime) else {
        return false;
    };
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, starter.core_port())).is_ok()
}
fn recover_fence(slot: &mut Slot, state: &Shared) -> Result<()> {
    if let Some(fence) = writer_fence(&state.root)? {
        ensure!(
            fence.recoverable || boot_id().is_ok_and(|current| current != fence.boot),
            "Steam writer exit cannot be proved. Restart the host, then retry recovery"
        );
        ensure!(
            native_writers_absent(&fence, state.starter.as_ref()),
            "Owned Steam native writers have not stopped"
        );
        clear_fence(&state.root)?;
    }
    if let Some(plan) = slot.reference.as_ref() {
        plan.retire_aliases()
            .map_err(|_| crate::standalone::cloud::setup_unavailable())?;
        slot.reference = None;
    }
    slot.quarantined = false;
    slot.content.take();
    Ok(())
}

async fn refresh(slot: &mut Slot, state: &Shared, active: bool) -> Result<Value> {
    refresh_within(slot, state, active, Duration::from_secs(2)).await
}
/// While a game holds the lease, one slow status must not end it: a busy host (the app
/// starting) can stall the core for seconds, and a timed-out request cannot be retried.
const PLAYING_STATUS_LIMIT: Duration = Duration::from_secs(15);
async fn refresh_within(
    slot: &mut Slot,
    state: &Shared,
    active: bool,
    limit: Duration,
) -> Result<Value> {
    let runtime = slot.core.as_mut().context("Steam core unavailable")?;
    let mut status = tokio::time::timeout(limit, runtime.request("status", json!({})))
        .await
        .context("Steam status timed out")??;
    let valid =
        status["authenticated"] == true && status["steam_id"].as_str() == runtime.account_id();
    if !valid || status["playing_elsewhere"] == true {
        if status["playing_elsewhere"] == true {
            // A sign-in beside the other session only meets it again: no warm-up signs
            // in until a launch has.
            state.warmups_off.store(true, Ordering::Release);
        }
        *state.status.write().await = (
            Instant::now(),
            json!({"ready":false,"authenticated":false,"active_lease":active,"playing_elsewhere":status["playing_elsewhere"]==true}),
        );
        ensure!(valid, "Steam session changed");
        anyhow::bail!("Steam is using this account in another session");
    }
    status["active_lease"] = json!(active);
    status["pid"] = json!(runtime.id());
    status["environment"] = serde_json::to_value(runtime.environment())?;
    if let Some(plan) = slot.reference.as_ref() {
        ensure!(
            status["reference_fingerprint"].as_str() == Some(plan.fingerprint.as_str()),
            "Protected Steam reference changed"
        );
        // The host places the core's Cloud archives with these.
        status["save_roots"] = serde_json::to_value(plan.cloud_roots()?)?;
    }
    *state.status.write().await = (Instant::now(), status.clone());
    Ok(status)
}
async fn serve(stream: UnixStream, state: Arc<Shared>, key: String) -> Result<()> {
    ensure!(
        stream.peer_cred()?.uid() == unsafe { libc::geteuid() },
        "Invalid Steam session peer"
    );
    let caller = stream
        .peer_cred()?
        .pid()
        .and_then(|pid| u32::try_from(pid).ok())
        .and_then(crate::core_process::Observation::new)
        .context("Steam session caller identity is unavailable")?;
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    let mut stopping = state.stop.subscribe();
    let header = tokio::time::timeout(Duration::from_secs(2), line(&mut read))
        .await??
        .context("Missing Steam session authorization")?;
    // The channel is an owner-local boundary, not a sandbox against hostile same-UID code.
    ensure!(
        header["authorization"].as_str() == Some(key.as_str()),
        "Invalid Steam session authorization"
    );
    let request = tokio::time::timeout(Duration::from_secs(2), line(&mut read))
        .await??
        .context("Missing Steam session operation")?;
    let id = &request["id"];
    let op = request["operation"].as_str().unwrap_or("");
    ensure!(!*state.stop.borrow(), "Steam session owner is stopping");
    if op == "ping" {
        return reply(
            &mut write,
            id,
            Ok(json!({"alive":true,"hostOwned":state.host_owned})),
        )
        .await;
    }
    if op == "yield-host" {
        if state.host_owned {
            return reply(
                &mut write,
                id,
                Ok(json!({"yielded":false,"hostOwned":true})),
            )
            .await;
        }
        let slot = match state.slot.try_lock() {
            Ok(slot) => Some(slot),
            Err(_) => after_warmup(&state).await,
        };
        let Some(mut slot) = slot else {
            return reply(
                &mut write,
                id,
                Ok(json!({"yielded":false,"activeLease":true})),
            )
            .await;
        };
        if slot.quarantined {
            return reply(
                &mut write,
                id,
                Ok(json!({"yielded":false,"quarantined":true})),
            )
            .await;
        }
        drain(&mut slot, &state).await;
        if slot.quarantined || slot.core.is_some() || writer_fence(&state.root)?.is_some() {
            return reply(
                &mut write,
                id,
                Ok(json!({"yielded":false,"quarantined":true})),
            )
            .await;
        }
        // Keep the slot while acknowledging and signalling stop, so no new
        // native lease slips between the verified drain and listener handoff.
        reply(&mut write, id, Ok(json!({"yielded":true}))).await?;
        state.yielded.store(true, Ordering::Release);
        let _ = state.stop.send(true);
        return Ok(());
    }
    if op == "catalogue-register" {
        let (sender, mut requests) = tokio::sync::mpsc::channel::<IdentityReply>(1);
        {
            let mut providers = state.catalogues.lock().await;
            providers.retain(|p| !p.is_closed());
            ensure!(providers.len() < 8, "Steam status provider limit reached");
            providers.push(sender);
        }
        reply(&mut write, id, Ok(json!({"registered":true}))).await?;
        loop {
            tokio::select! {
                _=stopping.changed()=>break,
                _=caller_lost(&caller)=>break,
                _=read.fill_buf()=>break,
                request=requests.recv()=>{
                    let Some(response)=request else{break};
                    write.write_all(b"{\"id\":\"identity\",\"operation\":\"status\"}\n").await?;
                    let result=tokio::time::timeout(Duration::from_secs(3),line(&mut read)).await??.context("Steam status provider stopped")?;
                    ensure!(result["id"]=="identity"&&result["ok"]==true,"Invalid Steam status provider reply");
                    let _=response.send(filtered_identity(result["result"].clone()));
                }
            }
        }
        return Ok(());
    }
    if op == "catalogue-account" {
        let providers = state.catalogues.lock().await.clone();
        let mut identities = tokio::task::JoinSet::new();
        for provider in providers
            .into_iter()
            .filter(|provider| !provider.is_closed())
        {
            identities.spawn(async move {
                let (sender, receiver) = tokio::sync::oneshot::channel();
                if provider.try_send(sender).is_err() {
                    return None;
                }
                tokio::time::timeout(Duration::from_secs(2), receiver)
                    .await
                    .ok()
                    .and_then(Result::ok)
            });
        }
        let mut account = None;
        while let Some(result) = identities.join_next().await {
            if let Ok(Some(value)) = result
                && value["authenticated"] == true
            {
                let current = value["steam_id"].as_str().map(str::to_owned);
                if account.is_some() && account != current {
                    account = None;
                    break;
                }
                account = current;
            }
        }
        return reply(
            &mut write,
            id,
            Ok(json!({"authenticated":account.is_some(),"steam_id":account})),
        )
        .await;
    }
    if op == "reset" {
        let reset = reset(&state).await;
        return reply(&mut write, id, Ok(json!({"reset":reset}))).await;
    }
    if op == "content-mutation" {
        let app = request["payload"]["appId"]
            .as_str()
            .context("Missing Steam app")?;
        crate::valid_app(app)?;
        let result = async {
            let slot = match state.slot.try_lock() {
                Ok(slot) => Some(slot),
                Err(_) => after_warmup(&state).await,
            };
            if let Some(mut slot) = slot {
                if slot.quarantined {
                    recover_fence(&mut slot, &state)?;
                }
                if slot.app.as_deref() == Some(app) && slot.core.is_some() {
                    slot.content = Some(crate::installation_lease::InstallationLease::acquire(
                        &state.root,
                        app,
                    )?);
                    drain(&mut slot, &state).await;
                }
            }
            ensure!(
                content_fence_allows(&state.root, app)?,
                "Steam owns or is recovering this game's files"
            );
            Ok(json!({"ready":true}))
        }
        .await;
        return reply(&mut write, id, result).await;
    }
    if op == "status" {
        let status = if let Ok(mut slot) = state.slot.try_lock() {
            // Status gates the next acquire, so apply the recovery acquire would when the
            // fence names its writers: once they have exited, Steam must not stay blocked.
            // Fences with unknown writers still need an explicit recovery.
            if slot.core.is_none()
                && writer_fence(&state.root).is_ok_and(|f| f.is_some_and(|f| f.recoverable))
            {
                let _ = recover_fence(&mut slot, &state);
            }
            if slot.quarantined {
                json!({"ready":false,"authenticated":false,"active_lease":true})
            } else if slot.core.is_some() {
                match refresh(&mut slot, &state, false).await {
                    Ok(value) => value,
                    Err(_) => {
                        drain(&mut slot, &state).await;
                        state.status.read().await.1.clone()
                    }
                }
            } else {
                let (seen, mut value) = state.status.read().await.clone();
                if seen.elapsed() >= ELSEWHERE_HOLD && value["playing_elsewhere"] == true {
                    value["playing_elsewhere"] = json!(false);
                }
                value["active_lease"] =
                    json!(slot.quarantined || writer_fence(&state.root)?.is_some());
                value
            }
        } else if warming(&state).is_some() {
            // A warm-up gives way to a launch, so it never reads as a stale or lost core.
            json!({"ready":false,"authenticated":false,"active_lease":true,"warming":true})
        } else {
            let cache = state.status.read().await;
            ensure!(
                cache.0.elapsed() < Duration::from_secs(6),
                "Steam session observation is stale"
            );
            cache.1.clone()
        };
        return reply(&mut write, id, Ok(status)).await;
    }
    let warmup = op == "acquire" && request["payload"]["warmup"] == true;
    let warm_app = warmup.then(|| request["payload"]["appId"].as_str().unwrap_or_default());
    // What a launch waits for, for its log.
    let held_by = match warming(&state).as_ref() {
        Some(warm) if request["payload"]["appId"] == warm.app.as_str() => "after=own_warmup",
        Some(_) => "after=other_warmup",
        None => "after=brief_hold",
    };
    let mut slot_was = "free";
    let timeline = if warmup {
        warm_app.map(mygs_library::log::LaunchTimeline::warm_up)
    } else {
        mygs_library::log::LaunchTimeline::from_context(&request["payload"]["launchTrace"])
    };
    let slot = match take_slot(&state, warm_app) {
        Some(slot) => Some(slot),
        None if op == "acquire" => {
            slot_was = held_by;
            let slot = slot_when_free(
                &state,
                &request,
                &mut read,
                &mut write,
                &mut stopping,
                &caller,
            )
            .await
            // A launch that waited as well goes first: the warm-up does not run.
            .filter(|_| !warmup || state.launches_waiting.load(Ordering::Acquire) == 0);
            if let (Some(_), Some(app)) = (&slot, warm_app) {
                *warming(&state) = Some(Warm::of(app));
            }
            slot
        }
        None => slot_to_stop(&state).await,
    };
    let claimed = warmup && slot.is_some();
    let Some(mut slot) = slot else {
        if op == "quiescent" {
            return reply(&mut write, id, Ok(json!({"quiescent":false}))).await;
        }
        if warmup {
            return reply(&mut write, id, Err(warmup_refused())).await;
        }
        return reply(
            &mut write,
            id,
            Err(anyhow::anyhow!("Steam is using another game active lease")),
        )
        .await;
    };
    // Declared after the slot, so the claim ends before the slot is released.
    let _warming = claimed.then(|| WarmEnded(&state));
    // A warm-up's claim reads as a proven cleanup (`cleanup_proven`), so it is never made
    // over a cleanup that is still open; recovering one is left to a launch.
    if claimed
        && (slot.quarantined
            || slot.core.is_none() && !matches!(writer_fence(&state.root), Ok(None)))
    {
        return reply(&mut write, id, Err(warmup_refused())).await;
    }
    if op == "quiescent" {
        let result = async {
            drain(&mut slot, &state).await;
            if slot.quarantined {
                recover_fence(&mut slot, &state)?;
            }
            *state.status.write().await = (
                Instant::now(),
                json!({"ready":false,"authenticated":false,"active_lease":false}),
            );
            Ok(json!({"quiescent":true}))
        }
        .await;
        return reply(&mut write, id, result).await;
    }
    if op == "stop-account" {
        let result = async {
            // No account named (`stop_running`): whichever one the core plays with.
            let account = request["payload"]["steamId"].as_str();
            if slot
                .core
                .as_ref()
                .is_some_and(|runtime| account.is_none() || runtime.account_id() == account)
            {
                drain(&mut slot, &state).await;
            }
            if slot.quarantined {
                recover_fence(&mut slot, &state)?;
            }
            if slot.core.is_none() {
                *state.status.write().await = (
                    Instant::now(),
                    json!({"ready":false,"authenticated":false,"active_lease":false}),
                );
            }
            ensure!(
                account.is_some() || slot.core.is_none(),
                "Steam is still running"
            );
            Ok(json!({"stopped":true}))
        }
        .await;
        return reply(&mut write, id, result).await;
    }
    *state.status.write().await = (
        Instant::now(),
        json!({"ready":false,"authenticated":false,"active_lease":true}),
    );
    let lease = async {
        // From the request to here: the caller's own steps and the wait for the slot.
        mygs_library::log::stage("prepare.core_slot", slot_was);
        serve_lease(
            &mut read,
            &mut write,
            &request,
            &state,
            &mut slot,
            &mut stopping,
            &caller,
        )
        .await
    };
    let result = if let Some(trace) = timeline {
        trace.scope(lease).await
    } else {
        lease.await
    };
    if let Err(error) = &result {
        // The caller only sees the lease end; keep the reason.
        mygs_library::log::line(
            "steam",
            &format!(
                "Steam lease ended: {}",
                mygs_library::log::redact(&format!("{error:#}"))
            ),
        );
        drain(&mut slot, &state).await;
    }
    result
}
async fn serve_lease(
    read: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    write: &mut tokio::net::unix::OwnedWriteHalf,
    request: &Value,
    state: &Shared,
    slot: &mut Slot,
    stopping: &mut watch::Receiver<bool>,
    caller: &crate::core_process::Observation,
) -> Result<()> {
    let id = &request["id"];
    // `serve` claimed the warm-up before it called here.
    let warmup = (request["payload"]["warmup"] == true)
        .then(|| {
            warming(state)
                .as_ref()
                .map(|warm| (warm.give_way.subscribe(), warm.stage.clone()))
        })
        .flatten();
    ensure!(
        request["operation"] == "acquire",
        "Invalid Steam session operation"
    );
    if slot.quarantined {
        ensure!(
            slot.core.is_none(),
            "Steam cleanup is quarantined; retry explicit service recovery"
        );
        recover_fence(slot, state)?;
    }
    let app = request["payload"]["appId"]
        .as_str()
        .context("Missing Steam app")?;
    crate::valid_app(app)?;
    let account = request["payload"]["steamId"]
        .as_str()
        .context("Missing Steam account")?;
    let metadata =
        crate::credentials::read_metadata(&state.root)?.context("Steam account unavailable")?;
    ensure!(metadata.steam_id == account, "Steam account changed");
    if let Err(error) = state.starter.validate(app, account) {
        reply(write, id, Err(preparation_error("preflight", error))).await?;
        return Ok(());
    }
    let mapping = request["payload"]
        .get("referenceMapping")
        .filter(|value| !value.is_null())
        .map(|value| {
            serde_json::from_value::<crate::core_reference::ReferenceMapping>(value.clone())
        })
        .transpose()?;
    let mut reference = match state.starter.reference_plan(app, account, mapping.as_ref()) {
        Ok(plan) => plan,
        Err(error) => {
            reply(
                write,
                id,
                Err(crate::standalone::cloud::setup_failed(
                    "reference_plan",
                    error,
                )),
            )
            .await?;
            return Ok(());
        }
    };
    // An enriched live view must remain the authority for recovery after gameplay.
    // Rebuilding only the provisional two-tool plan would unnecessarily drain it.
    if let (Some(current), Some(previous)) = (reference.as_ref(), slot.reference.as_ref())
        && current.app_id == previous.app_id
        && current.steam_id == previous.steam_id
        && current.home == previous.home
        && current.steam_root == previous.steam_root
        && current.content_path == previous.content_path
        && current.compat_data_path == previous.compat_data_path
        && current.shared == previous.shared
        && current.mapping().native_roots == previous.mapping().native_roots
        && serde_json::to_value(&current.compat_tool)?
            == serde_json::to_value(&previous.compat_tool)?
        && previous.revalidate().is_ok()
    {
        reference = Some(previous.clone());
    }
    mygs_library::log::stage("prepare.core_plan", "built");
    let mut stale = slot
        .core
        .as_ref()
        .is_some_and(|runtime| runtime.account_id() != Some(account) || runtime.is_offline())
        || slot.reference.as_ref().map(|plan| &plan.fingerprint)
            != reference.as_ref().map(|plan| &plan.fingerprint);
    // A core kept warm is the usual start of a launch. One that no longer answers
    // (a busy host stalls it for seconds) or lost its session is replaced like any stale
    // core, so the launch starts its own instead of failing. Another session of the
    // account is Steam's answer: a new core would get the same.
    if !stale
        && slot.core.is_some()
        && refresh(slot, state, true)
            .await
            .is_err_and(|error| error_code(&error) != "signin_session_conflict")
    {
        stale = true;
    }
    // Checked before the drain: a refused warm-up leaves the core another game left warm.
    if warmup.is_some()
        && (stale || slot.core.is_none())
        && (state.warmups_off.load(Ordering::Acquire)
            || crate::core_auth_budget::spare(&state.root, account) < WARMUP_SPARE)
    {
        mygs_library::log::stage("end", "result=refused");
        reply(write, id, Err(warmup_refused())).await?;
        return Ok(());
    }
    if stale {
        let stops = slot.core.is_some();
        drain(slot, state).await;
        if stops {
            mygs_library::log::stage("prepare.core_stop", "done");
        }
        ensure!(!slot.quarantined, "Owned Steam cleanup is unverified");
    }
    if let Some(plan) = reference.as_ref() {
        plan.revalidate().map_err(|error| {
            mygs_library::log::line("steam", &format!("Steam reference plan invalid: {error:#}"));
            crate::standalone::cloud::setup_at("reference_validate")
        })?;
    }
    ensure!(!slot.quarantined, "Owned Steam cleanup is unverified");
    slot.app = Some(app.into());
    let content = crate::installation_lease::InstallationLease::acquire(&state.root, app)?;
    // A warm-up only checks that no install job owns the game. Kept, its reader lease
    // would fail the launch's own installation check (an exclusive probe) for this game.
    // The writer fence and the content-mutation wait keep a job off the game meanwhile.
    slot.content = warmup.is_none().then_some(content);
    // Only a caller that asks gets progress lines: an older one reads each line as the reply.
    let wants_progress = request["payload"]["progress"] == true;
    let (steps, mut announced) = tokio::sync::mpsc::unbounded_channel();
    let is_warmup = warmup.is_some();
    let (asked, warm_stage) = warmup.unzip();
    // A lease is never asked to give way: its channel keeps the first value.
    let mut give_way = asked.clone().unwrap_or_else(|| watch::channel(0).1);
    let signs_in = slot.core.is_none();
    // Whether the warm-up's caller left, and whether a step of it was cut off.
    let (mut left, mut cut) = (false, false);
    let prepared = {
        let preparation = PROGRESS.scope(steps, async {
            if let Some(runtime) = slot.core.as_mut() {
                write_fence(&state.root, app, &runtime.writer_observations())?;
                mygs_library::log::stage("prepare.core_start", "skipped=warm_core");
            } else {
                // Track cleanup authority before prepare/spawn/login can have side effects or yield.
                slot.reference = reference.clone();
                state
                    .starter
                    .start_reference(app, account, &mut slot.core, &mut slot.reference)
                    .await?;
            }
            let mut status = refresh(slot, state, true)
                .await
                .map_err(|error| preparation_error("readiness", error))?;
            if let Some(mapping) = mapping.as_ref().filter(|_| {
                reference.is_none() && !slot.core.as_ref().is_some_and(Runtime::is_offline)
            }) {
                let runtime = slot.core.as_mut().context("Steam core unavailable")?;
                let binding = runtime.cloud_binding(
                    app.parse()?,
                    mapping.content_path.clone(),
                    if mapping.compat_data_path.is_some() {
                        crate::standalone::cloud::CloudPlatform::Proton
                    } else {
                        crate::standalone::cloud::CloudPlatform::LinuxNative
                    },
                    mapping.compat_data_path.clone(),
                )?;
                let capability = runtime
                    .cloud_capability(&binding)
                    .await
                    .map_err(|_| crate::standalone::cloud::setup_at("reference_plan"))?;
                if capability.state != crate::standalone::cloud::CloudState::Disabled {
                    return Err(crate::standalone::cloud::setup_at("reference_plan"));
                }
                status["cloud_disabled"] = json!(true);
                status["cloud_unsupported"] =
                    json!(capability.reason.as_deref() == Some("cloud_unsupported"));
            }
            Ok(status)
        });
        let preparation = GIVE_WAY.scope(asked, preparation);
        tokio::pin!(preparation);
        loop {
            tokio::select! {
                biased;
                Some(stage)=announced.recv()=>{
                    // A launch of the same game that waits behind the warm-up shows it.
                    if let (Some(told), Some(stage)) = (&warm_stage, stage) {
                        told.send_replace(Some(stage));
                    }
                    if wants_progress {
                        // A warm-up is no launch: it names no stage, it only shows life.
                        send_progress(write, stage.filter(|_| !is_warmup)).await;
                    }
                }
                result=&mut preparation=>break result,
                _=stopping.changed()=>{
                    cut = true;
                    break Err(anyhow::anyhow!("Steam session stopping"))
                }
                // A sign-in in flight is never cut for a caller that can wait: it ends
                // only when asked to give way now.
                _=asked_to_give_way_now(&mut give_way), if is_warmup=>{
                    cut = true;
                    break Err(warmup_gave_way())
                }
                _=caller_lost(caller), if !is_warmup=>break Err(anyhow::anyhow!("Steam lease owner stopped")),
                _=read.fill_buf(), if !left=>{
                    if !is_warmup {
                        break Err(anyhow::anyhow!("Steam lease cancelled"));
                    }
                    // The host stops a warm-up by leaving (a game starts, or a newer page
                    // was opened). The step in flight finishes and no other core starts,
                    // unless a launch of this game waits for the core.
                    left = true;
                    if let Some(warm) = warming(state).as_ref().filter(|warm| !warm.launch_waits) {
                        ask_to_give_way(&warm.give_way, GIVE_WAY_AT_STEP);
                    }
                }
            }
        }
    };
    // Steps announced in the same turn that finished the preparation.
    while let Ok(stage) = announced.try_recv() {
        if wants_progress {
            send_progress(write, stage.filter(|_| !is_warmup)).await;
        }
    }
    // Steam did not answer the sign-in: an offline core is never reused, so nothing was
    // warmed. It ends like a failed warm-up sign-in and no other warm-up repeats it.
    let prepared = match prepared {
        Ok(_) if is_warmup && slot.core.as_ref().is_some_and(Runtime::is_offline) => {
            Err(warmup_refused())
        }
        prepared => prepared,
    };
    if is_warmup {
        // Giving way before a core start is no failure; anything else that ends a warm-up
        // early may have been its sign-in.
        if cut
            || prepared
                .as_ref()
                .is_err_and(|error| error_code(error) != "warmup_gave_way")
        {
            state.warmups_off.store(true, Ordering::Release);
        }
    } else if signs_in
        && prepared.is_ok()
        && slot.core.as_ref().is_some_and(|core| !core.is_offline())
    {
        state.warmups_off.store(false, Ordering::Release);
    }
    if let Err(error) = &prepared {
        if is_warmup {
            mygs_library::log::stage("end", &format!("result={}", error_code(error)));
        }
        drain(slot, state).await;
        let sent = reply(write, id, prepared).await;
        // A warm-up's caller may have left already.
        return if is_warmup { Ok(()) } else { sent };
    }
    let writers = slot
        .core
        .as_mut()
        .context("Steam core unavailable")?
        .writer_observations();
    publish_fence(&state.root, app, &writers, !writers.is_empty())?;
    if is_warmup {
        // Released at once, as a lease's `release`: the core stays for the idle window
        // and the next acquire of this game reuses it.
        if let Err(error) = refresh(slot, state, false).await {
            drain(slot, state).await;
            let _ = reply(write, id, Err(error)).await;
            return Ok(());
        }
        slot.released = Some(Instant::now());
        // Asked again every few minutes: a core that was already there is not worth a line.
        if signs_in {
            mygs_library::log::stage("end", "result=ready");
        }
        // The caller may be gone; the warm core stays either way.
        let _ = reply(write, id, Ok(json!({"warmed":true}))).await;
        return Ok(());
    }
    reply(write, id, prepared).await?;
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    loop {
        let request = tokio::select! {
            _=stopping.changed()=>None,
            _=caller_lost(caller)=>None,
            _=interval.tick()=>{
                match refresh_within(slot,state,true,PLAYING_STATUS_LIMIT).await {
                    Ok(_) => continue,
                    Err(error) => {
                        // This ends the game: the reason is kept.
                        mygs_library::log::line("steam", &format!("Steam lease ended during play: {error:#}"));
                        None
                    }
                }
            },
            request=line(read)=>request?,
        };
        let Some(request) = request else {
            drain(slot, state).await;
            break;
        };
        let id = &request["id"];
        let op = request["operation"].as_str().unwrap_or("");
        if op == "release" {
            let status = refresh(slot, state, false).await;
            if status.is_err() {
                drain(slot, state).await;
                reply(write, id, status).await?;
                break;
            }
            slot.released = Some(Instant::now());
            slot.content.take();
            reply(write, id, Ok(json!({"released":true}))).await?;
            break;
        }
        ensure!(
            matches!(
                op,
                "status"
                    | "app.running"
                    | "cloud.inspect"
                    | "cloud.archive"
                    | "cloud.compare"
                    | "cloud.capability"
                    | "cloud.status"
                    | "cloud.sync"
                    | "cloud.resolve"
            ),
            "Invalid Steam operation"
        );
        if op.starts_with("cloud.")
            && slot
                .reference
                .as_ref()
                .is_some_and(|plan| plan.revalidate().is_err())
        {
            drain(slot, state).await;
            reply(
                write,
                id,
                Err(crate::standalone::cloud::setup_unavailable()),
            )
            .await?;
            break;
        }
        let mut result = {
            let runtime = slot.core.as_mut().context("Steam core unavailable")?;
            let operation = runtime.request(op, request["payload"].clone());
            tokio::pin!(operation);
            tokio::select! {
                result=&mut operation=>result,
                _=stopping.changed()=>Err(anyhow::anyhow!("Steam session stopping")),
                _=caller_lost(caller)=>Err(anyhow::anyhow!("Steam lease owner stopped")),
                _=read.fill_buf()=>Err(anyhow::anyhow!("Steam lease cancelled")),
            }
        };
        if op.starts_with("cloud.")
            && slot
                .reference
                .as_ref()
                .is_some_and(|plan| plan.revalidate().is_err())
        {
            result = Err(crate::standalone::cloud::setup_unavailable());
        }
        if result
            .as_ref()
            .is_err_and(|error| !crate::standalone::unsupported(error))
        {
            drain(slot, state).await;
            reply(write, id, result).await?;
            break;
        }
        let uncertain = if op.starts_with("cloud.")
            && !matches!(
                op,
                "cloud.inspect" | "cloud.archive" | "cloud.compare" | "cloud.capability"
            ) {
            match result.as_ref().ok().and_then(|value| {
                serde_json::from_value::<crate::standalone::cloud::CloudStatus>(value.clone()).ok()
            }) {
                None => {
                    result = Err(anyhow::anyhow!("Steam returned an invalid Cloud result"));
                    true
                }
                Some(mut status) => {
                    let unknown = status.reason.as_deref().is_some_and(|reason| {
                        crate::standalone::cloud::public_reason(&status) != reason
                    });
                    if unknown {
                        // The core's code is the cause; only a plain code reaches the log.
                        let code = status.reason.as_deref().unwrap_or_default();
                        let code = if !code.is_empty()
                            && code.len() <= 64
                            && code
                                .bytes()
                                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                        {
                            code
                        } else {
                            "invalid"
                        };
                        mygs_library::log::line(
                            "steam",
                            &format!("{op} reported {code}, shown as core_cloud_unavailable"),
                        );
                        status.reason = Some("core_cloud_unavailable".into());
                    }
                    let uncertain = unknown
                        || match status.state {
                            crate::standalone::cloud::CloudState::Failed
                            | crate::standalone::cloud::CloudState::Syncing => true,
                            crate::standalone::cloud::CloudState::Unavailable => !matches!(
                                status.reason.as_deref(),
                                Some(
                                    "download_required"
                                        | "state_uninitialized"
                                        | "prefix_mapping_unverified"
                                        | "home_mapping_unverified"
                                        | "content_mapping_unverified"
                                        | "content_not_registered"
                                        | "backend_mismatch"
                                        | "invalid_binding"
                                        | "game_running"
                                        | "account_unavailable"
                                        | "account_mismatch"
                                )
                            ),
                            _ => false,
                        };
                    result = Ok(serde_json::to_value(status)?);
                    uncertain
                }
            }
        } else {
            false
        };
        if uncertain {
            drain(slot, state).await;
        }
        reply(write, id, result).await?;
        if uncertain {
            break;
        }
    }
    Ok(())
}
async fn caller_lost(caller: &crate::core_process::Observation) {
    while caller.alive() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
async fn query(root: &Path, operation: &str, payload: Value) -> Result<Value> {
    let deadline = if matches!(
        operation,
        "quiescent" | "stop-account" | "content-mutation" | "yield-host" | "reset"
    ) {
        Duration::from_secs(12)
    } else {
        Duration::from_secs(3)
    };
    tokio::time::timeout(deadline, async {
        let stream = connect(root).await?;
        let (read, mut write) = stream.into_split();
        let mut bytes =
            serde_json::to_vec(&json!({"id":"control","operation":operation,"payload":payload}))?;
        bytes.push(b'\n');
        write.write_all(&bytes).await?;
        let reply = line(&mut BufReader::new(read))
            .await?
            .context("Steam session stopped")?;
        ensure!(
            reply["ok"] == true,
            "{}",
            if reply["error"] == "coordinator_reboot_required" {
                "Steam writer exit cannot be proved. Restart the host, then retry recovery"
            } else {
                "Steam has an active lease or is unavailable"
            }
        );
        Ok(reply["result"].clone())
    })
    .await
    .context("Steam session status timed out")?
}
pub async fn status(root: &Path) -> Result<Value> {
    query(root, "status", json!({})).await
}
pub async fn listener_ready(root: &Path) -> Result<()> {
    ensure!(
        query(root, "ping", json!({})).await?["alive"] == true,
        "Steam session listener is unavailable"
    );
    Ok(())
}
pub async fn verified_steam_account(root: &Path) -> Result<Option<String>> {
    let value = status(root).await?;
    if value["playing_elsewhere"] == true {
        return Ok(None);
    }
    if value["playing_elsewhere"] == true {
        return Ok(None);
    }
    let native = (value["authenticated"] == true && value["playing_elsewhere"] != true)
        .then(|| value["steam_id"].as_str().map(str::to_owned))
        .flatten();
    if native.is_some() {
        return Ok(native);
    }
    let catalogue = query(root, "catalogue-account", json!({})).await?;
    Ok(catalogue["steam_id"]
        .as_str()
        .filter(|_| catalogue["authenticated"] == true)
        .map(str::to_owned))
}

pub async fn quiescent(root: &Path) -> Result<bool> {
    match query(root, "quiescent", json!({})).await {
        Ok(value) => Ok(value["quiescent"] == true),
        Err(error) => {
            if cleanup_proven(root).await.unwrap_or(false) {
                Ok(true)
            } else {
                Err(error)
            }
        }
    }
}
/// Asks the coordinator to reset after an abandoned lease; true when it did.
pub async fn reset_after_abandon(root: &Path) -> Result<bool> {
    Ok(query(root, "reset", json!({})).await?["reset"] == true)
}
pub async fn cleanup_proven(root: &Path) -> Result<bool> {
    match status(root).await {
        // A warm-up holds nothing of a launch and claims only a clean slot, so a
        // launch that ends beside one is released at once.
        Ok(value) => Ok(value["active_lease"] == false || value["warming"] == true),
        Err(error) => {
            if writer_fence(root)?.is_some() {
                return Ok(false);
            }
            match private_file(&root.join("core-session.lock")) {
                Ok(file) => Ok(mygs_library::exclusive_lock::ExclusiveLock::try_new(file).is_ok()),
                Err(_) if !root.join("core-session.lock").exists() => Ok(true),
                Err(_) => Err(error),
            }
        }
    }
}
/// `cleanup_proven` for a launch that ends. The stop of a stalled core kept warm,
/// by the idle refresh or a status read, reads as an open cleanup for its seconds though
/// nothing of the launch is on that core: the answer is waited for instead of leaving the
/// host's admission blocked. A cleanup that is truly open still fails, `BRIEF_HOLD` later.
pub async fn cleanup_proven_soon(root: &Path) -> Result<bool> {
    let until = Instant::now() + BRIEF_HOLD;
    while !cleanup_proven(root).await? {
        if Instant::now() >= until {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(true)
}

fn content_fence_allows(root: &Path, app: &str) -> Result<bool> {
    Ok(writer_fence(root)?.is_none_or(|fence| fence.recoverable && fence.app != app))
}
pub async fn prepare_content_mutation(root: &Path, app: &str) -> Result<()> {
    crate::valid_app(app)?;
    match query(root, "content-mutation", json!({"appId":app})).await {
        Ok(value) => {
            ensure!(
                value["ready"] == true,
                "Steam content ownership is unavailable"
            );
            Ok(())
        }
        Err(error) => {
            if content_fence_allows(root, app)? {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}
pub async fn stop_account(root: &Path, account: &str) -> Result<()> {
    query(root, "stop-account", json!({"steamId":account}))
        .await
        .map(|_| ())
}
/// Stops the core of whichever account it runs with, for a sign-out that cannot read the saved
/// account. Fails when one still runs or may still run.
pub async fn stop_running(root: &Path) -> Result<()> {
    let Err(error) = query(root, "stop-account", json!({})).await else {
        return Ok(());
    };
    // Nobody answers: fine only when it is proven that nothing runs.
    if listener_ready(root).await.is_err() && cleanup_proven(root).await.unwrap_or(false) {
        return Ok(());
    }
    Err(error)
}

#[cfg(test)]
#[path = "session_coordinator_tests.rs"]
mod tests;
