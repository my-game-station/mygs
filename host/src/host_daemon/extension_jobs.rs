//! `extensions.install_release {id | url, tag, agreed, confirm_runs_as_user, channel?}`: install any
//! listed release of an emulator (update, older version, first install) as a job of kind
//! `extension-install`, shown in Downloads with progress (downloading, checking, installing)
//! and cancellable until the new version is put in place.
use super::extension_updates;
use super::extensions::{
    begin_change, busy, busy_reply, fail, install_code, install_failure, text,
};
use super::recomp_changes::{Asked, question};
use super::{Shared, blocking};
use crate::operations::transfers::{WorkFuture, Worker};
use mygs_downloads::{ErrorCategory, JobError, JobKind, JobPhase, JobRecord, Outcome, Progress};
use mygs_extension::agreed::{Agreed, ReleaseChanged};
use mygs_extension::channels::ChannelLookup;
use mygs_extension::channels::version_from_tag;
use mygs_extension::install::{
    Cancelled, Hooks, NoPackage, OldProtocol, RecompFileChanged, RecompRollbackUnsupported, Stage,
    parse_repo_url, repo_identity,
};
use mygs_extension::manifest::{valid_channel_id, valid_id};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Weak};
use tokio::sync::watch;

use crate::host_library::{
    PageOf, PageTarget, PlannedJob, Refusal, Viewer, create_writable, game_builds, game_versions,
    page_jobs::{disabled, generated},
};
use crate::operations::transfers::{
    ACCEPTED, Prepare, PrepareFuture, extension_is_exclusive, holds_data,
};
use anyhow::{Context, ensure};
use mygs_downloads::{ExtensionJob, JobAdmission, JobNotify};
use mygs_extension::{
    install::hold_current_release,
    protocol::{JobPlan, JobPlanParams, JobResume, Roots},
};
use mygs_page::Description;
use mygs_store_contract::{StoreError, codes};
use std::{
    collections::HashMap,
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

/// The job store of emulator installs.
pub const STORE: &str = "extensions";

pub(super) fn register(shared: &Arc<Shared>) {
    shared.stores.registry().register_worker(
        STORE,
        JobKind::ExtensionInstall,
        Arc::new(InstallWorker(Arc::downgrade(shared))),
    );
    let shared = shared.clone();
    tokio::spawn(async move {
        let (store, _) = environment_store(&shared);
        let registry = shared.stores.registry().clone();
        blocking(move || release_orphaned_leases(&registry, &store)).await;
    });
}

/// At start no extension job runs (opening the registry failed every unfinished one), so a
/// compat job's `Installer` lease still on disk is left by a host that stopped: give it back,
/// or games in that environment stay `busy` and later jobs wait forever.
fn release_orphaned_leases(
    registry: &crate::operations::transfers::Registry,
    store: &mygs_runners::EnvironmentStore,
) {
    for record in registry.list() {
        if record.kind != JobKind::Extension || !record.phase.finished() {
            continue;
        }
        let Some(id) = stored_environment(&record) else {
            continue;
        };
        if let Err(e) =
            crate::host_library::extension_environments::release_orphaned(store, &id, &record.id)
        {
            mygs_library::log::line(
                "jobs",
                &format!("MyGS job {}: environment {id}: {e:#}", record.id),
            );
        }
    }
}

pub(super) async fn install_release(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    if request.get("confirm_runs_as_user") != Some(&json!(true)) {
        return fail("Confirm that the emulator's code runs as your user.");
    }
    let Some(tag) = text(request, "tag").map(str::to_owned) else {
        return fail("Choose a version.");
    };
    let channel = match request.get("channel") {
        None | Some(Value::Null) => None,
        // An installed emulator's channel is checked against its declared channels below. A
        // first install (by URL) has none installed yet: the add dialog's choice comes from
        // the inspected list, so only the form is checked; an id the emulator turns out not to
        // declare counts as its default.
        Some(Value::String(c)) if valid_channel_id(c) => Some(c.clone()),
        Some(Value::String(_)) => return fail("Unknown channel."),
        Some(_) => return fail("Invalid request."),
    };
    if busy(shared).await {
        return busy_reply();
    }
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    // What the job installs: the recorded repository of an installed emulator, or a URL.
    let target = match (request.get("id"), text(request, "url")) {
        (Some(_), _) => {
            let Some(id) = text(request, "id")
                .filter(|id| valid_id(id))
                .map(str::to_owned)
            else {
                return fail("Unknown emulator.");
            };
            shared.library.ensure_loaded().await;
            if !shared.library.0.lock().await.extension_ids().contains(&id) {
                return fail("The emulator is not installed.");
            }
            let tag = tag.clone();
            blocking(move || {
                let installer = config.installer(&root);
                let source = installer.source(&id).ok_or_else(|| {
                    anyhow::anyhow!("This emulator was not installed from a repository.")
                })?;
                let name = installer
                    .current(&id)?
                    .map_or_else(|| id.clone(), |(m, _)| m.name);
                // A requested channel the emulator does not declare is its default one.
                let declared = installer.channels(&id);
                let channel = channel.map(|c| declared.effective(Some(&c)));
                // The release's own channel when the list knows it, else the chosen one.
                let listed = installer
                    .cached_releases(&id)
                    .and_then(|l| l.releases.into_iter().find(|r| r.tag == tag))
                    .map(|r| r.channel);
                let channel = channel.or(listed).unwrap_or_else(|| installer.channel(&id));
                Ok::<_, anyhow::Error>((Some(id), name, source.url, Some(channel)))
            })
            .await
        }
        (None, Some(url)) => match parse_repo_url(url) {
            Ok(repo) => Ok((
                None,
                repo.repo.clone(),
                repo.canonical_url(),
                // Without a choice none is recorded: the emulator's default applies.
                channel,
            )),
            Err(e) => Err(e),
        },
        (None, None) => return fail("Choose an emulator."),
    };
    let (id, name, url, channel) = match target {
        Ok(t) => t,
        Err(e) => return fail(e),
    };
    let agreed = request.get("agreed").and_then(Agreed::read);
    let Some(agreed) = agreed.filter(|a| a.tag.as_ref() == Some(&tag)) else {
        if let Some(id) = &id {
            extension_updates::forget_agreed(shared, id, &tag).await;
        }
        return install_failure(ReleaseChanged.into());
    };
    let version = version_from_tag(&tag).to_owned();
    let payload = json!({
        "extension": {"id": id, "name": name, "version": version, "tag": tag, "channel": channel},
        "url": url,
        // Every run compares it again.
        "agreed": agreed,
        // A first install saves the channel the owner chose.
        "set_channel": request.get("channel").is_some_and(|c| !c.is_null()),
    });
    match shared.stores.registry().submit(
        JobKind::ExtensionInstall,
        STORE,
        None,
        Some(format!("{name} {version}")),
        None,
        payload,
    ) {
        Ok(record) => json!({"ok": true, "job_id": record.id}),
        Err(e) => fail(e),
    }
}

struct InstallWorker(Weak<Shared>);

fn job_error(message: impl Into<String>, cause: impl std::fmt::Display) -> JobError {
    JobError {
        retry_after: None,
        category: ErrorCategory::Internal,
        code: None,
        message: message.into(),
        cause: mygs_library::log::redact(&format!("{cause:#}")).into_owned(),
        input: None,
    }
}

impl Worker for InstallWorker {
    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let shared = self.0.upgrade();
        let record = record.clone();
        Box::pin(async move {
            // A cancel cleans up nothing more: the staging folder is gone with the install.
            if record.phase == JobPhase::Cancelled {
                return Ok(Outcome::Stopped);
            }
            let shared = shared.ok_or_else(|| job_error("The host is stopping", "no host"))?;
            if shared.stores.registry().restored(&record.id) {
                return Err(job_error(
                    "Interrupted by a restart. Start the install again",
                    "created before this host started",
                ));
            }
            let ended = run(&shared, &record, progress, stop).await;
            let details = &record.payload["extension"];
            if let Err(e) = &ended
                && e.code.as_deref() == Some(codes::RELEASE_CHANGED)
                && let (Some(id), Some(tag)) = (details["id"].as_str(), details["tag"].as_str())
            {
                extension_updates::forget_agreed(&shared, id, tag).await;
            }
            ended
        })
    }
}

async fn run(
    shared: &Arc<Shared>,
    record: &JobRecord,
    progress: watch::Sender<Progress>,
    stop: watch::Receiver<bool>,
) -> Result<Outcome, JobError> {
    let details = &record.payload["extension"];
    let (Some(url), Some(tag)) = (record.payload["url"].as_str(), details["tag"].as_str()) else {
        return Err(job_error("Invalid install job", "missing url or tag"));
    };
    let (url, tag) = (url.to_owned(), tag.to_owned());
    let expected = details["id"].as_str().map(str::to_owned);
    let channel = details["channel"]
        .as_str()
        .filter(|c| valid_channel_id(c))
        .map(str::to_owned);
    let set_channel = record.payload["set_channel"] == true;
    let Some(agreed) = Agreed::read(&record.payload["agreed"]) else {
        return Err(install_error(ReleaseChanged.into()));
    };
    let accepted = record
        .payload
        .get(ACCEPTED)
        .and_then(|asked| serde_json::from_value::<Asked>(asked.clone()).ok());
    // One install, update, rollback or removal at a time; game starts are refused meanwhile.
    let _installing = shared.install_lock.lock().await;
    let _changing = begin_change(shared).await.map_err(|reply| {
        let message = reply["message"]
            .as_str()
            .or(reply["error"].as_str())
            .unwrap_or("The host is busy")
            .to_owned();
        JobError {
            retry_after: None,
            category: ErrorCategory::Conflict,
            code: None,
            cause: message.clone(),
            message,
            input: None,
        }
    })?;
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let job = record.id.clone();
    let host = shared.clone();
    let installed = blocking(move || {
        let mut installer = config.installer(&root);
        // A cancel pressed while the job waited for the lock.
        if *stop.borrow() {
            return Err(Cancelled.into());
        }
        // The previous version is still on disk: when it is the release agreed to, switch back to
        // it (the same files rollback uses) instead of downloading it again.
        if let Some(id) = &expected
            && installer.previous(id).as_deref() == Some(version_from_tag(&tag))
        {
            if installer.is_recomp(id) {
                return Err(RecompRollbackUnsupported.into());
            }
            let kept = installer.previous_source(id);
            if kept.is_some_and(|s| s.is(&agreed)) {
                if let Err(e) = host.stores.registry().set_status(&job, "Installing") {
                    mygs_library::log::line("jobs", &format!("MyGS job {job}: {e:#}"));
                }
                let version = installer.rollback(id)?;
                return Ok((id.clone(), version));
            }
        }
        let prepared = match expected.as_deref().and_then(|id| installer.source(id)) {
            Some(source) => installer.prepare_release_with(&source.repo()?, &tag),
            None => installer.prepare_release(&url, &tag),
        };
        let summary = match prepared {
            Err(e) if e.downcast_ref::<NoPackage>().is_some() => {
                // Not offered again.
                if let Some(id) = &expected
                    && let Err(e) = installer.refuse_release(id, &tag)
                {
                    mygs_library::log::line("jobs", &format!("MyGS job {job}: {e:#}"));
                }
                return Err(e);
            }
            r => r?,
        };
        super::store_registry::refuse_reserved(&summary.manifest.id)?;
        // Under the install lock; this summary is what is downloaded and swapped in.
        let installed = installer.source(&summary.manifest.id);
        let update = installed.is_some_and(|s| {
            s.repo()
                .is_ok_and(|r| repo_identity(&r) == agreed.repository)
        });
        agreed.check(&summary, update)?;
        installer.recomp_unseen = summary.manifest.recomp && agreed.launcher.is_none();
        if let Some(id) = &expected {
            anyhow::ensure!(
                summary.manifest.id == *id,
                "This release is another emulator ({}).",
                summary.manifest.id
            );
        }
        if summary.manifest.recomp {
            if !update {
                super::storage_control::prepare_download(
                    &host.options.library,
                    host.stores.store_registry()?.as_ref(),
                    &summary.manifest.id,
                    &super::game_folders::recomp_folder(&summary.manifest.id),
                    None,
                )?;
            }
            let locations_file =
                mygs_library::layout::data(&host.options.library.data_home).join("locations.json");
            let (install, data) = super::game_folders::recomp_roots(
                &locations_file,
                &root,
                &summary.manifest.id,
                &mygs_extension::install::repo_identity(&summary.repo),
            )?;
            installer.recomp_install = Some(install);
            installer.recomp_data = Some(data);
        }
        // The yes is for the release that was asked about, not for what its tag names now.
        installer.recomp_accepted = accepted
            .filter(|asked| asked.agreed.check(&summary, false).is_ok())
            .map(|asked| asked.file);
        let registry = host.stores.registry();
        let stage = |s: Stage| {
            let word = match s {
                Stage::Downloading => "Downloading",
                Stage::Checking => "Checking",
                Stage::Installing => "Installing",
            };
            if let Err(e) = registry.set_status(&job, word) {
                mygs_library::log::line("jobs", &format!("MyGS job {job}: {e:#}"));
            }
        };
        let report = |done: u64, total: u64| {
            progress.send_replace(Progress {
                done: Some(done),
                total: Some(total),
                fraction: (total > 0).then_some(done as f64 / total as f64),
                bytes_per_second: None,
                eta_seconds: None,
                step: None,
            });
        };
        let cancelled = || *stop.borrow();
        let done = installer.install_with(
            &summary,
            &Hooks {
                stage: Some(&stage),
                progress: Some(&report),
                cancelled: Some(&cancelled),
                channel: channel.clone(),
            },
        );
        if let Err(e) = &done
            && let Some(question) = question(&summary, e)
        {
            // Without it the job would wait for a yes that could never count.
            registry
                .ask(&job, question)
                .context("cannot keep the question")?;
        }
        done?;
        let id = summary.manifest.id.clone();
        if set_channel && let Some(channel) = &channel {
            installer.set_channel(&id, channel)?;
        }
        Ok::<_, anyhow::Error>((id, summary.manifest.version))
    })
    .await;
    match installed {
        Ok((id, version)) => {
            shared.library.reload_because("extension-job").await;
            extension_updates::after_change(shared, &id).await;
            // A store extension's store, over the supervisor of the version now installed.
            super::extension_store::attach(shared, &id).await;
            shared.reload.notify_one();
            Ok(Outcome::Completed(json!({"id": id, "version": version})))
        }
        Err(e) if e.downcast_ref::<Cancelled>().is_some() => Ok(Outcome::Stopped),
        Err(e) => Err(install_error(e)),
    }
}

/// A refused install as the job keeps it: a contract code for the known refusals.
fn install_error(e: anyhow::Error) -> JobError {
    if let Some(code) = install_code(&e) {
        return JobError {
            category: codes::category(code).expect("a contract code has a category"),
            code: Some(code.into()),
            // A package of an older protocol is the owner's to update: its own words.
            ..if let Some(old) = e.downcast_ref::<OldProtocol>() {
                job_error(old.to_string(), &e)
            } else if let Some(changed) = e.downcast_ref::<RecompFileChanged>() {
                let changes = changed.changes.as_ref();
                let message = match changes.is_some_and(|c| c.against == "installed") {
                    true => "This update may run differently than the installed version.",
                    false => "The release changed",
                };
                job_error(message, &e)
            } else {
                job_error(format!("{e:#}"), &e)
            }
        };
    }
    match super::errors::typed(&e).cloned() {
        Some(typed) => JobError {
            category: typed.category,
            code: Some(typed.code),
            ..job_error(typed.message, &e)
        },
        None => job_error(format!("{e:#}"), &e),
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct JobKey {
    ext: String,
    game: Option<String>,
    item: String,
}

impl JobKey {
    fn from_record(record: &JobRecord) -> Option<Self> {
        Some(Self {
            ext: record.store.clone(),
            game: record.game_id.clone(),
            item: record.extension.as_ref()?.item.clone(),
        })
    }
}

struct JobContext {
    /// The canonical install path ends in the installed version. Pin both the folder and
    /// the marker, since rollback can switch away and back to the same folder inode.
    install: PathBuf,
    release: [File; 2],
    paired: bool,
    /// An accepted answer started it (`Cause::Answered`).
    answered: bool,
}

#[derive(Default)]
pub(super) struct JobContexts(std::sync::Mutex<HashMap<JobKey, Arc<JobContext>>>);

impl JobContext {
    fn check(&self, install: &Path, release: &[File; 2]) -> anyhow::Result<()> {
        ensure!(self.install == install, "extension version changed");
        for (expected, current) in self.release.iter().zip(release) {
            let (expected, current) = (expected.metadata()?, current.metadata()?);
            ensure!(
                (expected.dev(), expected.ino()) == (current.dev(), current.ino()),
                "extension release changed"
            );
        }
        Ok(())
    }
}

pub(super) fn unavailable(error: anyhow::Error) -> Refusal {
    mygs_library::log::line(
        "jobs",
        &format!("MyGS extension job: {error:#}").replace(['\r', '\n'], " "),
    );
    Refusal::new(
        503,
        codes::EXTENSION_UNAVAILABLE,
        "The extension is unavailable; try again.",
    )
}

fn active() -> Refusal {
    Refusal::new(409, codes::JOB_ACTIVE, "This job is already running.")
}

fn refusal_error(refusal: Refusal) -> JobError {
    JobError {
        retry_after: None,
        category: codes::category(refusal.code).unwrap_or(ErrorCategory::Internal),
        code: Some(refusal.code.into()),
        cause: refusal.code.into(),
        message: refusal.message,
        input: None,
    }
}

pub(super) async fn enabled_release(install: PathBuf) -> Result<(File, [File; 2]), Refusal> {
    blocking(move || {
        let locked = hold_current_release(&install).map_err(unavailable)?;
        let marker = install
            .parent()
            .expect("checked extension folder")
            .join(".disabled");
        match marker.symlink_metadata() {
            Ok(_) => Err(disabled()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(locked),
            Err(error) => Err(unavailable(error.into())),
        }
    })
    .await
}

fn fields(planned: &PlannedJob) -> (ExtensionJob, Value) {
    let plan = &planned.plan;
    let extension = ExtensionJob {
        item: planned.request.job.clone(),
        label: plan.label.clone(),
        steps: plan.steps.clone(),
        admission: JobAdmission {
            blocks_launch: plan.admission.blocks_launch,
            pauses_while_playing: plan.admission.pauses_while_playing,
            runs_while_playing: plan.admission.runs_while_playing,
            counts_against_downloads: plan.admission.counts_against_downloads,
        },
        notify: JobNotify {
            completed: plan.notify.completed,
            failed: plan.notify.failed,
        },
        changes_software: plan.changes_software,
        resumable: plan.resumable,
        // A cancelled build comes back here, so MyGS removes the folder it gave the job.
        cleanup: plan.cleanup
            || super::game_jobs::build_dir(&Value::Object(planned.request.params.clone()))
                .is_some(),
        game: planned.game_id.clone(),
    };
    (extension, json!({"plan": plan, "params": planned.request}))
}

fn request(item: &str, cleanup: bool, resume: Option<JobResume>) -> JobPlanParams {
    JobPlanParams {
        job: item.into(),
        game: None,
        params: Map::new(),
        cleanup,
        resume,
    }
}

fn checkpoint(record: &JobRecord, kept_data: bool) -> Option<JobResume> {
    record
        .extension
        .as_ref()
        .filter(|job| job.resumable && kept_data)
        .and(record.stage.as_ref())
        .map(|stage| JobResume {
            step: stage.index,
            done: record.progress.done,
            total: record.progress.total,
        })
}

pub(super) async fn start_job(
    shared: &Arc<Shared>,
    of: PageOf<'_>,
    viewer: Viewer<'_>,
    item: &str,
) -> Result<(JobRecord, Description), Refusal> {
    let clients = shared.options.profile.join("clients");
    let (job, snapshot) = submit_job(
        shared,
        of,
        viewer,
        item,
        None,
        Some(&clients),
        Cause::Pressed,
    )
    .await?;
    // A missed refresh must not conceal the UUID of a durably accepted start.
    let page = match shared.library.page(of, viewer, &clients).await {
        Ok(page) => page,
        Err(_) => {
            let (page, target) = snapshot.expect("page starts take a resolved snapshot");
            shared
                .library
                .finish_served_page(page, &target, viewer)
                .await
        }
    };
    Ok((job, page))
}

pub(super) async fn retry_job(
    shared: &Arc<Shared>,
    old: &JobRecord,
    viewer: Viewer<'_>,
) -> Result<JobRecord, Refusal> {
    let key = JobKey::from_record(old).ok_or_else(|| {
        Refusal::new(
            404,
            codes::ITEM_UNKNOWN,
            "The extension job is no longer available.",
        )
    })?;
    submit_job(
        shared,
        page_of_record(old),
        viewer,
        &key.item,
        Some(old),
        None,
        Cause::Pressed,
    )
    .await
    .map(|(job, _)| job)
}

/// The owner's (or MyGS's, `automatic`) update of a protocol 3 game with channels. An
/// automatic job waits while a game runs or streams (`transfers::automatic`).
pub(super) async fn start_update(
    shared: &Arc<Shared>,
    game: &str,
    automatic: bool,
) -> Result<JobRecord, Refusal> {
    let profile = shared.options.profile.clone();
    let owner = super::blocking(move || super::local::local_identity(&profile))
        .await
        .map_err(|e| unavailable(anyhow::anyhow!(e)))?;
    let viewer = Viewer {
        client: &owner,
        paired: false,
    };
    submit_job(
        shared,
        PageOf::Game(game),
        viewer,
        "update",
        None,
        None,
        if automatic {
            Cause::Automatic
        } else {
            Cause::Pressed
        },
    )
    .await
    .map(|(job, _)| job)
}

/// Why a job starts.
#[derive(Clone, Copy)]
pub(super) enum Cause<'a> {
    Pressed,
    /// MyGS itself: it waits while a game runs or streams (`transfers::automatic`).
    Automatic,
    /// The accepted answer to this question. It stands in for the button's `remote` flag, and
    /// for nothing else: a paired device still cannot change software.
    Answered(&'a str),
}

pub(super) async fn submit_job(
    shared: &Arc<Shared>,
    of: PageOf<'_>,
    viewer: Viewer<'_>,
    item: &str,
    retry: Option<&JobRecord>,
    clients: Option<&Path>,
    cause: Cause<'_>,
) -> Result<(JobRecord, Option<(Description, PageTarget)>), Refusal> {
    if viewer.paired && !matches!(of, PageOf::Game(_)) {
        return Err(Refusal::new(
            403,
            codes::OWNER_ONLY,
            "Only the host's owner can change this.",
        ));
    }
    let library = &shared.library;
    let target = library.target(of).await?;
    let _write = target.write.clone().lock_owned().await;
    if target.disabled {
        return Err(disabled());
    }
    if let Some(old) = retry {
        check_target(old, &target.ext, target.game.as_deref())?;
    }
    let registry = shared.stores.registry();
    // The jobs that write or remove a protocol 3 game's builds share its folder: one at a time.
    let builds = |item: &str| item == "update" || game_builds::HOST_ACTIONS.contains(&item);
    let running = |item: &str| registry.extension_active(&target.ext, target.game.as_deref(), item);
    if running(item)
        || (target.v3.is_some()
            && builds(item)
            && (running("update") || game_builds::HOST_ACTIONS.iter().any(|item| running(item))))
    {
        return Err(active());
    }
    let (_, release) = {
        // A same-version repair stops the old adapter before releasing this gate.
        let _installing = shared.install_lock.lock().await;
        enabled_release(target.install.clone()).await?
    };
    let context = Arc::new(JobContext {
        install: target.install.clone(),
        release,
        paired: viewer.paired,
        answered: matches!(cause, Cause::Answered(_)),
    });
    let _hold = target.supervisor.hold();
    let resume = match retry {
        Some(old) => {
            let current = registry
                .get(&old.id)
                .ok_or_else(|| Refusal::new(404, codes::JOB_UNKNOWN, "No job has this id."))?;
            checkpoint(&current, holds_data(&current))
        }
        None => None,
    };
    if target.v3.is_some() && matches!(item, "build" | "rebuild" | "update") {
        let stores = shared.stores.store_registry().map_err(unavailable)?;
        super::store_ops::prepare_folder(&shared.options.library, &stores, &target.ext, None)
            .await
            .map_err(|e| {
                mygs_library::log::line("jobs", &format!("build folder not made: {e:#}"));
                Refusal::new(409, codes::STORAGE, "The location is unavailable")
            })?;
    }
    let location = super::game_folders::for_source(shared, &target.ext);
    let planned = library
        .plan_job(
            of,
            viewer,
            request(item, false, resume),
            location.as_deref(),
            context.answered,
        )
        .await?;
    super::game_jobs::check_space(&planned)?;
    let snapshot = match clients {
        Some(clients) => Some(
            library
                .resolved_page(&target, viewer, clients, None)
                .await?,
        ),
        None => None,
    };
    let (extension, mut payload) = fields(&planned);
    match cause {
        Cause::Pressed => {}
        Cause::Automatic => payload["automatic"] = true.into(),
        Cause::Answered(ask) => payload["ask"] = ask.into(),
    }

    let _installing = shared.install_lock.lock().await;
    let _starting = shared.local_start.lock().await;
    if shared.shutting_down.load(Ordering::SeqCst) {
        return Err(Refusal::new(409, codes::BUSY, "The host is shutting down."));
    }
    let (_locked, current) = enabled_release(planned.roots.install.clone()).await?;
    context
        .check(&planned.roots.install, &current)
        .map_err(unavailable)?;
    register_job_worker(shared, &planned.ext);
    let key = JobKey {
        ext: planned.ext.clone(),
        game: planned.request.game.clone(),
        item: item.into(),
    };
    let submitted = {
        let mut contexts = super::lock(&shared.extension_job_contexts.0);
        let previous = contexts.insert(key.clone(), context);
        let submitted = registry.submit_extension(
            &planned.ext,
            planned.request.game.clone(),
            Some(planned.title),
            None,
            extension,
            payload,
        );
        if submitted.is_ok() {
            let present = registry
                .list()
                .iter()
                .filter_map(JobKey::from_record)
                .collect::<std::collections::HashSet<_>>();
            contexts.retain(|key, _| present.contains(key));
        } else if let Some(previous) = previous {
            contexts.insert(key, previous);
        } else {
            contexts.remove(&key);
        }
        submitted
    };
    match submitted {
        Ok(job) => {
            game_versions::end_passed_pin(&target, &planned.request).await;
            // The game's open questions of this extension are over: one of its jobs runs.
            let host = shared.clone();
            tokio::spawn(blocking(move || super::ask_control::settle(&host)));
            Ok((job, snapshot.map(|page| (page, target))))
        }
        Err(error) => {
            if error
                .downcast_ref::<StoreError>()
                .is_some_and(|e| e.code == codes::JOB_ACTIVE)
            {
                Err(active())
            } else {
                Err(unavailable(error))
            }
        }
    }
}

/// A paired device resumes in place only a job a paired device started, since the
/// replan keeps the starter's rights.
pub(super) fn started_by_paired(shared: &Shared, record: &JobRecord) -> bool {
    context_for(shared, record).is_some_and(|context| context.paired)
}

pub(super) fn register_job_worker(shared: &Arc<Shared>, ext: &str) {
    shared.stores.registry().register_worker(
        ext,
        JobKind::Extension,
        Arc::new(ExtensionWorker(Arc::downgrade(shared))),
    );
}

fn page_of_record(record: &JobRecord) -> PageOf<'_> {
    record
        .extension
        .as_ref()
        .and_then(|job| job.game.as_deref())
        .map_or(PageOf::Extension(&record.store), PageOf::Game)
}

fn check_target(record: &JobRecord, ext: &str, game: Option<&str>) -> Result<(), Refusal> {
    if ext == record.store && game == record.game_id.as_deref() {
        Ok(())
    } else {
        Err(Refusal::new(
            404,
            codes::ITEM_UNKNOWN,
            "The extension job is no longer available.",
        ))
    }
}

fn context_for(shared: &Shared, record: &JobRecord) -> Option<Arc<JobContext>> {
    let key = JobKey::from_record(record)?;
    super::lock(&shared.extension_job_contexts.0)
        .get(&key)
        .cloned()
}

struct ExtensionWorker(Weak<Shared>);

impl Worker for ExtensionWorker {
    fn prepare(&self, record: &JobRecord) -> PrepareFuture {
        let host = self.0.clone();
        let record = record.clone();
        Box::pin(async move {
            let Some(shared) = host.upgrade() else {
                return Prepare::Defer;
            };
            if record.payload["keep_data"] == true {
                return match replan(&shared, &record).await {
                    Ok(()) => Prepare::Requeue,
                    Err(error) => Prepare::Failed(refusal_error(error)),
                };
            }
            // A job in a shared environment holds its lease while it runs: it waits while a
            // game (or another job) uses the environment.
            let environment = match stored_environment(&record) {
                Some(id) => {
                    let (store, root) = environment_store(&shared);
                    let (ext, operation) = (record.store.clone(), record.id.clone());
                    match blocking(move || {
                        crate::host_library::extension_environments::hold(
                            &store, &root, &ext, &id, &operation,
                        )
                    })
                    .await
                    {
                        Ok(Some(held)) => Some(held),
                        Ok(None) => return Prepare::Defer,
                        Err(e) => return Prepare::Failed(worker_failure(e)),
                    }
                }
                None => None,
            };
            if record
                .extension
                .as_ref()
                .is_some_and(extension_is_exclusive)
            {
                match begin_change(&shared).await {
                    Ok(guard) => Prepare::Ready(Box::new((guard, environment))),
                    Err(_) => Prepare::Defer,
                }
            } else {
                Prepare::Ready(Box::new(environment))
            }
        })
    }

    fn start(
        &self,
        record: &JobRecord,
        _: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let host = self.0.clone();
        let record = record.clone();
        Box::pin(async move {
            let Some(shared) = host.upgrade() else {
                return Ok(Outcome::Stopped);
            };
            let cancelled = record.phase == JobPhase::Cancelled;
            let result = if cancelled {
                cleanup(&shared, &record).await
            } else {
                run_extension(&shared, &record, stop).await
            };
            let outcome = match &result {
                _ if cancelled => Some("cancelled"),
                Ok(Outcome::Completed(_)) => Some("completed"),
                Ok(Outcome::Stopped) => None,
                Err(_) => Some("failed"),
            };
            if let Some(outcome) = outcome
                && !shared.shutting_down.load(Ordering::SeqCst)
            {
                super::game_jobs::finished(&shared, &record, outcome).await;
            }
            // The job may have installed or removed games: re-read what library.list reports.
            if !shared.shutting_down.load(Ordering::SeqCst) {
                shared.library.reload_because("extension-job").await;
            }
            result
        })
    }
}

async fn replan(shared: &Arc<Shared>, record: &JobRecord) -> Result<(), Refusal> {
    let of = page_of_record(record);
    let target = shared.library.target(of).await?;
    let _write = target.write.lock().await;
    let key = JobKey::from_record(record).expect("extension job metadata");
    check_target(record, &target.ext, target.game.as_deref())?;
    let context = context_for(shared, record)
        .ok_or_else(|| unavailable(anyhow::anyhow!("missing live plan")))?;
    let (_, current) = enabled_release(target.install.clone()).await?;
    context
        .check(&target.install, &current)
        .map_err(unavailable)?;
    let viewer = Viewer {
        client: "",
        paired: context.paired,
    };
    let params = request(&key.item, false, checkpoint(record, true));
    let location = super::game_folders::for_source(shared, &target.ext);
    let plan = shared
        .library
        .plan_job(of, viewer, params, location.as_deref(), context.answered)
        .await?;
    let (extension, mut payload) = fields(&plan);
    // The question that started it: another Yes must not start it twice.
    if let Some(ask) = record.payload.get("ask") {
        payload["ask"] = ask.clone();
    }
    let _installing = shared.install_lock.lock().await;
    let _starting = shared.local_start.lock().await;
    let (_locked, current) = enabled_release(plan.roots.install.clone()).await?;
    context
        .check(&plan.roots.install, &current)
        .map_err(unavailable)?;
    shared
        .stores
        .registry()
        .replace_extension_plan(&record.id, extension, payload)
        .map_err(unavailable)?;
    game_versions::end_passed_pin(&target, &plan.request).await;
    Ok(())
}

async fn run_extension(
    shared: &Arc<Shared>,
    record: &JobRecord,
    stop: watch::Receiver<bool>,
) -> Result<Outcome, JobError> {
    let of = page_of_record(record);
    let target = shared.library.target(of).await.map_err(refusal_error)?;
    check_target(record, &target.ext, target.game.as_deref()).map_err(refusal_error)?;
    let context = context_for(shared, record)
        .context("missing live plan")
        .map_err(worker_failure)?;
    let plan: JobPlan = serde_json::from_value(record.payload["plan"].clone())
        .context("invalid stored plan")
        .map_err(worker_failure)?;
    let _hold = target.supervisor.hold();
    let mut roots = target.roots;
    roots
        .builds
        .extend(super::game_jobs::build_dir(super::game_jobs::params(
            record,
        )));
    execute(shared, record, plan, roots, &context, false, stop).await
}

async fn cleanup(shared: &Arc<Shared>, record: &JobRecord) -> Result<Outcome, JobError> {
    let mut stop = shared.shutdown.subscribe();
    if shared.shutting_down.load(Ordering::SeqCst) {
        return Ok(Outcome::Stopped);
    }
    // A build the adapter has nothing to clean up after: MyGS removes its folder (`game_jobs`).
    if super::game_jobs::build_dir(super::game_jobs::params(record)).is_some()
        && record.payload["plan"]["cleanup"] != true
    {
        return Ok(Outcome::Completed(Value::Null));
    }
    let (planned, context, _hold, _changing) = tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => return Ok(Outcome::Stopped),
        result = cleanup_plan(shared, record) => result?,
    };
    execute(
        shared,
        record,
        planned.plan,
        planned.roots,
        &context,
        true,
        stop,
    )
    .await
}

async fn cleanup_plan(
    shared: &Arc<Shared>,
    record: &JobRecord,
) -> Result<
    (
        PlannedJob,
        Arc<JobContext>,
        mygs_extension::supervisor::Hold,
        Option<super::extensions::Changing>,
    ),
    JobError,
> {
    let of = page_of_record(record);
    let target = shared.library.target(of).await.map_err(refusal_error)?;
    check_target(record, &target.ext, target.game.as_deref()).map_err(refusal_error)?;
    let _write = target.write.lock().await;
    let (_, current) = enabled_release(target.install.clone())
        .await
        .map_err(refusal_error)?;
    let context = match context_for(shared, record) {
        Some(context) => {
            context
                .check(&target.install, &current)
                .map_err(worker_failure)?;
            context
        }
        None => Arc::new(JobContext {
            install: target.install.clone(),
            release: current,
            paired: false,
            answered: false,
        }),
    };
    let hold = target.supervisor.hold();
    let viewer = Viewer {
        client: "",
        paired: context.paired,
    };
    let original = record.extension.as_ref().expect("extension job metadata");
    let planned = shared
        .library
        .plan_job(
            of,
            viewer,
            request(&original.item, true, None),
            None,
            context.answered,
        )
        .await
        .map_err(refusal_error)?;
    let (extension, _) = fields(&planned);
    let changing = if extension_is_exclusive(original) || extension_is_exclusive(&extension) {
        Some(
            begin_change(shared)
                .await
                .map_err(|_| worker_failure(anyhow::anyhow!("host is busy")))?,
        )
    } else {
        None
    };
    Ok((planned, context, hold, changing))
}

async fn execute(
    shared: &Arc<Shared>,
    record: &JobRecord,
    plan: JobPlan,
    roots: Roots,
    context: &JobContext,
    cleanup: bool,
    stop: watch::Receiver<bool>,
) -> Result<Outcome, JobError> {
    let before = if plan.changes_software && !cleanup {
        let roots = roots.clone();
        Some(
            blocking(move || generated::snapshot(&roots))
                .await
                .map_err(worker_failure)?,
        )
    } else {
        None
    };
    // The guardian inherits the release lock until its child has been spawned.
    let (release, current) = enabled_release(roots.install.clone())
        .await
        .map_err(refusal_error)?;
    context
        .check(&roots.install, &current)
        .map_err(worker_failure)?;
    let environment = plan
        .compat
        .as_ref()
        .and_then(|c| c.environment.as_deref())
        .map(|key| crate::host_library::extension_environments::environment_id(&record.store, key));
    let (store, compat_root) = environment_store(shared);
    let (plan, roots) = blocking(move || {
        plan.validate(&roots)?;
        create_writable(&plan.writable, &roots)?;
        let mut plan = plan;
        if let Some(id) = environment {
            // `validate` checked both: an installed program and a working directory.
            let program = PathBuf::from(plan.argv.first().context("empty argv")?);
            let (command, env) = crate::host_library::compat_command(
                &compat_root,
                &store,
                &id,
                &program,
                &plan.cwd,
            )?;
            plan.env.extend(env);
            plan.env
                .extend(session_env(|name| std::env::var(name).ok()));
            plan.env.insert(
                "MYGS_COMPAT_COMMAND".into(),
                serde_json::to_string(&command)?,
            );
        }
        Ok::<_, anyhow::Error>((plan, roots))
    })
    .await
    .map_err(worker_failure)?;
    let registry = shared.stores.registry();
    let guardian = shared
        .options
        .backend
        .with_file_name(mygs_library::programs::GUARDIAN);
    let outcome = super::extension_worker::run(
        &guardian,
        &plan,
        &record.id,
        cleanup,
        Some(release),
        stop,
        |stage, progress| {
            if !cleanup
                && let Err(error) = registry.report_extension_progress(&record.id, stage, progress)
            {
                mygs_library::log::line(
                    "jobs",
                    &format!(
                        "MyGS job {}: could not report progress: {error:#}",
                        record.id
                    ),
                );
            }
        },
    )
    .await?;
    if !cleanup && matches!(outcome, Outcome::Completed(_)) {
        blocking(move || {
            for build in &roots.builds {
                generated::record_build(build)?;
            }
            generated::record(&roots, before.as_ref(), Some(&current))
        })
        .await
        .map_err(worker_failure)?;
    }
    Ok(outcome)
}

/// The host's graphical session variables, so a Windows installer in a compat job can open a window.
pub(crate) fn session_env(get: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "XDG_RUNTIME_DIR",
        "XDG_SESSION_TYPE",
        "DBUS_SESSION_BUS_ADDRESS",
    ]
    .into_iter()
    .filter_map(|name| get(name).map(|value| (name.to_owned(), value)))
    .collect()
}

/// The scoped environment a stored plan's `compat.environment` names, if any.
fn stored_environment(record: &JobRecord) -> Option<String> {
    let key = record.payload["plan"]["compat"]["environment"].as_str()?;
    Some(crate::host_library::extension_environments::environment_id(
        &record.store,
        key,
    ))
}

/// The host's environment store and the compatibility settings root (`progress_control`).
fn environment_store(shared: &Shared) -> (mygs_runners::EnvironmentStore, PathBuf) {
    let library = &shared.options.library;
    let config = library.config_root();
    (
        mygs_runners::EnvironmentStore::new(
            config.clone(),
            mygs_library::layout::data(&library.data_home),
        ),
        config,
    )
}

fn worker_failure(error: anyhow::Error) -> JobError {
    JobError {
        retry_after: None,
        category: ErrorCategory::Internal,
        code: None,
        cause: format!("{error:#}").replace(['\r', '\n'], " "),
        message: "The extension job could not finish.".into(),
        input: None,
    }
}

#[cfg(test)]
#[path = "extension_jobs_tests.rs"]
mod tests;
