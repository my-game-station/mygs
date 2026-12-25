pub(crate) mod generated;

use super::game_builds;
use super::page::{adapter_refusal, item_unknown};
use super::{HostLibrary, InProcessLibrary, PageOf, Refusal, Viewer, drop_cached_page};
use crate::operations::transfers::Registry;
use mygs_downloads::{JobKind, JobRecord};
use mygs_extension::protocol3::{GameEntryV3, JOB_ACTIONS, JobParamsV3};
use mygs_extension::{
    adapter::AdapterError,
    protocol::{JOBS, JobPlan, JobPlanParams, Roots},
};
use mygs_page::{Description, Kind, validate::find};
use mygs_store_contract::codes;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(crate) struct PlannedJob {
    pub ext: String,
    pub title: String,
    pub game_id: Option<String>,
    pub roots: Roots,
    pub request: JobPlanParams,
    pub plan: JobPlan,
}

/// Job display text can come from an adapter. Keep paths and multiline diagnostics local.
pub(crate) fn safe_job_text(text: &str) -> bool {
    !text.contains(['/', '\\']) && !text.chars().any(char::is_control)
}

fn owner_only() -> Refusal {
    Refusal::new(403, "owner-only", "Only the host's owner can change this.")
}

pub(crate) fn disabled() -> Refusal {
    Refusal::new(409, "extension-disabled", "The extension is disabled.")
}

impl InProcessLibrary {
    /// Checks the current source item before planning. The caller serializes writes and
    /// submission with the extension's write lock.
    /// `location` is the extension's games folder (`game_folders`): a protocol 3 build gets
    /// its folder there. `answered`: an accepted question asked for it, which stands in for the
    /// button's `remote` flag.
    pub(crate) async fn plan_job(
        &self,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        mut request: JobPlanParams,
        location: Option<&Path>,
        answered: bool,
    ) -> Result<PlannedJob, Refusal> {
        if viewer.paired && !matches!(of, PageOf::Game(_)) {
            return Err(owner_only());
        }
        let target = self.target(of).await?;
        if target.disabled {
            return Err(disabled());
        }
        let _hold = target.supervisor.hold();
        let hello = target
            .supervisor
            .hello()
            .await
            .map_err(|e| adapter_refusal(&target.ext, "hello", e))?;
        if !hello.has(JOBS) {
            return Err(item_unknown());
        }
        // Build, Rebuild and Clean of a protocol 3 game are the host's own actions (the owner's
        // `game.build`), with or without a page button.
        // Update is MyGS's own too, for a game with channels.
        // Setup is the host's too, on the page of an extension that declares environments.
        // A question names a button of the page, never one of these.
        let host_action = !viewer.paired
            && !answered
            && hello.protocol >= 3
            && (target.v3.as_ref().is_some_and(|v3| {
                game_builds::HOST_ACTIONS.contains(&request.job.as_str())
                    || (request.job == "update" && !v3.channels.is_empty())
            }) || (request.job == "setup"
                && target.game.is_none()
                && !target.supervisor.manifest().environments.is_empty()));
        if !host_action {
            let page = self.source_page(&target).await?;
            let Some((_, item)) = find(&page, &request.job).filter(|(_, item)| {
                matches!(
                    item.kind,
                    Kind::Button {
                        launch: false,
                        job: true,
                        ..
                    }
                )
            }) else {
                return Err(item_unknown());
            };
            if viewer.paired && !item.remote && !answered {
                return Err(owner_only());
            }
        }
        request.game.clone_from(&target.game);
        request.params.clear();
        let mut roots = target.roots.clone();
        if hello.protocol >= 3 {
            let device = target.supervisor.device();
            match &target.v3 {
                Some(entry) if JOB_ACTIONS.contains(&request.job.as_str()) => {
                    let (typed, build) =
                        typed_params(&target, entry, &request, location, device.cloned()).await?;
                    if let Some((dir, kept)) = build {
                        // The earlier work is not in this folder: the job starts over.
                        if !kept {
                            request.resume = None;
                        }
                        roots.builds.push(dir);
                    }
                    if let Ok(serde_json::Value::Object(map)) = serde_json::to_value(typed) {
                        request.params = map;
                    }
                }
                _ => {
                    if let Some(device) = device {
                        request.params.insert(
                            "device".into(),
                            serde_json::to_value(device)
                                .map_err(|e| adapter_refusal(&target.ext, "job.plan", e.into()))?,
                        );
                    }
                }
            }
        }
        // A refused plan leaves no empty build folder behind (a resumed one keeps its work).
        let made = roots
            .builds
            .first()
            .filter(|_| request.resume.is_none())
            .cloned();
        let refused = |e: anyhow::Error| {
            if let Some(dir) = &made {
                let _ = std::fs::remove_dir(dir);
            }
            let declined = viewer.paired
                && e.downcast_ref::<AdapterError>().is_some_and(|error| {
                    matches!(error.code.as_str(), "failed" | "invalid-params")
                });
            let refusal = adapter_refusal(&target.ext, "job.plan", e);
            if declined {
                Refusal::new(
                    502,
                    "action-failed",
                    "The extension could not plan this job.",
                )
            } else {
                refusal
            }
        };
        let params = serde_json::to_value(&request).map_err(|e| refused(e.into()))?;
        let reply = target
            .supervisor
            .call("job.plan", params)
            .await
            .map_err(refused)?;
        let plan: JobPlan = serde_json::from_value(reply).map_err(|e| refused(e.into()))?;
        plan.validate_protocol(hello.protocol).map_err(refused)?;
        // A job's compatibility tool runs in a shared environment the extension declares.
        if let Some(compat) = &plan.compat {
            let key = compat.environment.as_deref().ok_or_else(|| {
                refused(anyhow::anyhow!(
                    "a job's compatibility tool needs an environment"
                ))
            })?;
            super::launch::shared_environment(
                target.supervisor.manifest(),
                &target.supervisor.environments(),
                key,
            )
            .map_err(refused)?;
        }
        if viewer.paired && plan.changes_software {
            return Err(owner_only());
        }
        // The player answered on the way to Play: that job may not keep the game from starting.
        // One that runs only while nothing plays holds the host itself.
        let admission = &plan.admission;
        if answered
            && !request.cleanup
            && (admission.blocks_launch
                || plan.changes_software
                || !(admission.runs_while_playing || admission.pauses_while_playing))
        {
            return Err(refused(anyhow::anyhow!(
                "a question may not start a job that keeps the game from starting"
            )));
        }
        let validation_roots = roots.clone();
        let validation_plan = plan.clone();
        tokio::task::spawn_blocking(move || validation_plan.validate(&validation_roots))
            .await
            .map_err(|e| refused(e.into()))?
            .map_err(refused)?;
        Ok(PlannedJob {
            ext: target.ext,
            title: target.title,
            game_id: target.game_id,
            roots,
            request,
            plan,
        })
    }
}

/// A protocol 3 job's typed parameters. A build or rebuild gets a fresh folder in the game's
/// build folder (`<games folder>/<game>`), returned second with whether it holds the work of an
/// earlier attempt; the cleanup run of a cancelled build gets none (MyGS removes the folder itself).
async fn typed_params(
    target: &super::PageTarget,
    entry: &GameEntryV3,
    request: &JobPlanParams,
    location: Option<&Path>,
    device: Option<mygs_extension::protocol3::DeviceFacts>,
) -> Result<(JobParamsV3, Option<(PathBuf, bool)>), Refusal> {
    let (config, game_id) = (
        target.config.clone(),
        target.game_id.clone().unwrap_or_default(),
    );
    let settings = {
        let (config, game_id) = (config.clone(), game_id.clone());
        tokio::task::spawn_blocking(move || mygs_runners::game_settings(&config, &game_id))
            .await
            .map_err(|e| storage(e.into()))?
            .map_err(storage)?
    };
    if let Some(missing) = entry
        .inputs
        .iter()
        .find(|i| !i.optional && !settings.inputs.contains_key(&i.id))
    {
        return Err(Refusal::new(
            409,
            codes::VALUE_INVALID,
            format!("Needs {}", missing.label),
        ));
    }
    let channel = super::game_versions::channel(entry, &settings);
    let update = request.job == "update" && !entry.channels.is_empty();
    let version = if update {
        super::game_versions::update_target(target, entry, &settings).await?
    } else {
        super::game_versions::current_version(entry).unwrap_or_else(|| "0".into())
    };
    // An update of a built game is a new build beside the current one (the last good build).
    let built = entry
        .build
        .as_ref()
        .is_some_and(|b| b.state != "not_needed");
    let builds = (matches!(request.job.as_str(), "build" | "rebuild") || (update && built))
        && !request.cleanup;
    let build = if builds {
        let location = location.ok_or_else(|| {
            Refusal::new(
                409,
                codes::STORAGE,
                "Add a game location in Settings first.",
            )
        })?;
        let (location, game) = (location.to_owned(), target.game.clone().unwrap_or_default());
        let id = game_builds::build_id(&version, &settings.inputs);
        let (record, resume) = (
            settings.builds.clone().unwrap_or_default(),
            request.resume.is_some(),
        );
        let build = tokio::task::spawn_blocking(move || -> anyhow::Result<(PathBuf, bool)> {
            // The game's builds stay together, even after the default location changes.
            let folder = match record.folder.clone().filter(|f| f.is_dir()) {
                Some(folder) => folder,
                None => {
                    use crate::host_daemon::game_folders::create;
                    create(&create(&location)?.join(&game))?
                }
            };
            let dir = folder.join(game_builds::fresh_id(&record, &id));
            // A fresh start never builds on a leftover of a stopped attempt; a resume does.
            let kept = resume && dir.is_dir();
            if !resume && dir.symlink_metadata().is_ok() {
                mygs_library::sweep::remove_tree(&dir, &game_builds::NEVER)?;
            }
            mygs_runners::create_directory_no_symlinks(&dir)?;
            mygs_runners::update_game_settings(&config, &game_id, |s| {
                s.builds.get_or_insert_default().folder = Some(folder);
                Ok(())
            })?;
            Ok((dir, kept))
        })
        .await
        .map_err(|e| storage(e.into()))?
        .map_err(storage)?;
        Some(build)
    } else {
        None
    };
    Ok((
        JobParamsV3 {
            action: request.job.clone(),
            location: build.as_ref().map(|(dir, _)| dir.clone()),
            version: Some(version),
            channel,
            inputs: settings.inputs,
            profile: super::game_profiles::applied(target).await?,
            payload: serde_json::Value::Null,
            device,
        },
        build,
    ))
}

fn storage(e: anyhow::Error) -> Refusal {
    mygs_library::log::line("host", &format!("myhost: game build folder: {e:#}"));
    Refusal::new(500, codes::STORAGE, "The game location cannot be used.")
}

/// Bind the newest eligible job to each button and its progress items on a served page.
pub(super) fn bind(page: &mut Description, ext: &str, game: Option<&str>, jobs: &Registry) {
    let now = jobs.now();
    let records = jobs.list();
    let mut newest: HashMap<&str, &JobRecord> = HashMap::new();
    for record in &records {
        if record.kind != JobKind::Extension
            || record.store != ext
            || record.game_id.as_deref() != game
            || (record.phase.finished() && now.saturating_sub(record.updated) > 86_400)
        {
            continue;
        }
        let Some(extension) = &record.extension else {
            continue;
        };
        let current = newest.entry(&extension.item).or_insert(record);
        if (record.updated, record.order) > (current.updated, current.order) {
            *current = record;
        }
    }
    for item in page
        .sections
        .iter_mut()
        .flat_map(|section| &mut section.items)
    {
        let key = match &item.kind {
            Kind::Button { job: true, .. } => Some(item.id.as_str()),
            Kind::Progress { job } => Some(job.as_str()),
            _ => None,
        };
        if let Some(record) = key.and_then(|key| newest.get(key)) {
            item.job_id = Some(record.id.clone());
            if matches!(item.kind, Kind::Button { .. }) && !record.phase.finished() {
                item.disabled_reason = Some(record.status.clone());
            }
        }
    }
}

impl HostLibrary {
    /// Use the public game identity for game-page invalidations and the store id for settings.
    pub(crate) fn job_page_changed(&mut self, record: &JobRecord) {
        let Some(job) = &record.extension else { return };
        let target = match job.game.as_deref() {
            Some(id) => self
                .entries
                .iter()
                .find(|entry| entry.game_id == id && entry.extension() == Some(&record.store))
                .map(|entry| Some(entry.game.source_id.as_str())),
            None => Some(None),
        };
        if let Some(game) = target
            && let Some(ext) = self.extensions.get_mut(&record.store)
        {
            drop_cached_page(ext, game);
        }
        self.changes.library_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::transfers::{Clock, Registry};
    use mygs_downloads::{ExtensionJob, Settings};
    use serde_json::json;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    use std::time::Duration;

    struct TestClock(AtomicU64);

    impl Clock for TestClock {
        fn now(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }

        fn sleep(&self, wait: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(tokio::time::sleep(wait))
        }

        fn jitter(&self) -> f64 {
            0.0
        }
    }

    #[tokio::test]
    async fn page_job_binding_is_scoped_and_expires_after_one_day() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(AtomicU64::new(100)));
        let jobs =
            Registry::open(dir.path().join("jobs"), Settings::default(), clock.clone()).unwrap();
        let source: mygs_page::Description = serde_json::from_value(json!({"sections": [{
            "id": "tools", "surface": "panel", "title": "Tools", "items": [
                {"id": "build", "kind": "button", "label": "Build", "job": true},
                {"id": "progress", "kind": "progress", "label": "Progress", "job": "build"}
            ]
        }]}))
        .unwrap();
        let extension = ExtensionJob {
            item: "build".into(),
            label: "Build game files".into(),
            steps: vec!["Relinking".into()],
            admission: Default::default(),
            notify: Default::default(),
            changes_software: false,
            resumable: false,
            cleanup: false,
            game: Some("library-id".into()),
        };
        let submit = |store: &str, game: Option<&str>, item: &str| {
            jobs.submit_extension(
                store,
                game.map(str::to_owned),
                None,
                None,
                ExtensionJob {
                    item: item.into(),
                    ..extension.clone()
                },
                json!({}),
            )
            .unwrap()
        };
        let served = |game| {
            let mut page = source.clone();
            bind(&mut page, "testemu", game, &jobs);
            let [button, progress] = page.sections.remove(0).items.try_into().unwrap();
            (button, progress)
        };
        let assert_unbound = |game| {
            let (button, progress) = served(game);
            assert_eq!(button.job_id, None);
            assert_eq!(button.disabled_reason, None);
            assert_eq!(progress.job_id, None);
        };
        submit("otheremu", Some("adapter-id"), "build");
        submit("testemu", Some("other-game"), "build");
        submit("testemu", Some("adapter-id"), "other-item");
        assert_unbound(Some("adapter-id"));
        assert_unbound(None);

        let job = submit("testemu", Some("adapter-id"), "build");
        let (button, progress) = served(Some("adapter-id"));
        assert_eq!(button.job_id.as_deref(), Some(job.id.as_str()));
        assert_eq!(progress.job_id, button.job_id);
        assert_eq!(button.disabled_reason.as_deref(), Some(job.status.as_str()));
        assert_eq!(progress.disabled_reason, None);
        assert_unbound(None);

        let assert_terminal = |id: &str| {
            let (button, progress) = served(Some("adapter-id"));
            assert_eq!(button.job_id.as_deref(), Some(id));
            assert_eq!(progress.job_id, button.job_id);
            assert_eq!(button.disabled_reason, None);
        };
        jobs.cancel(&job.id, true).await.unwrap();
        clock.0.store(100 + 86_400, Ordering::Relaxed);
        assert_terminal(&job.id);
        let mut with_source_reason = source.clone();
        with_source_reason.sections[0].items[0].disabled_reason = Some("Unavailable".into());
        bind(
            &mut with_source_reason,
            "testemu",
            Some("adapter-id"),
            &jobs,
        );
        assert_eq!(
            with_source_reason.sections[0].items[0]
                .disabled_reason
                .as_deref(),
            Some("Unavailable")
        );
        clock.0.store(101 + 86_400, Ordering::Relaxed);
        assert_unbound(Some("adapter-id"));

        let fresh = submit("testemu", Some("adapter-id"), "build");
        jobs.cancel(&fresh.id, true).await.unwrap();
        assert_terminal(&fresh.id);
        jobs.clear_one(&fresh.id).unwrap();
        assert_unbound(Some("adapter-id"));

        let settings = submit("testemu", None, "build");
        assert_eq!(served(None).0.job_id, Some(settings.id));
        assert_unbound(Some("adapter-id"));
    }
}
