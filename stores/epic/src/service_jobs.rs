//! Epic jobs: automatic updates, submission, transfers, uninstall and shutdown, and the
//! state files a transfer stages and publishes.
use super::*;
use crate::progress::{self, Reading};
use mygs_store_contract::steps;

impl EpicService {
    /// Enqueue cached available updates only after shared opt-in. Explicit
    /// Update remains a user request and follows the preemption policy.
    pub async fn queue_automatic_updates(&self) -> Result<()> {
        if self.0.stopping.load(Ordering::Relaxed)
            || !self.scheduler()?.settings().automatic_updates
            || self.status()?["authenticated"] != true
        {
            return Ok(());
        }
        let Some(sink) = self.0.jobs.get() else {
            return Ok(());
        };
        for game in discover_cached_library(&self.0.root)?.games {
            if !game.installed
                || game.available_version.is_none()
                || game.available_version == game.version
            {
                continue;
            }
            let queued = sink.records("epic").iter().any(|record| {
                record.game_id.as_deref() == Some(&format!("epic:{}", game.app_name))
                    && (!record.phase.finished()
                        // A failed automatic update needs explicit intervention,
                        // rather than repeatedly consuming bandwidth.
                        || (record.payload["kind"] == "update"
                            && record.payload["target_version"].as_str()
                                == game.available_version.as_deref()))
            });
            if queued {
                continue;
            }
            self.submit(JobSpec {
                app_name: game.app_name,
                kind: "update".into(),
                install_dir: None,
                platform: Some(game.platform),
                target_version: game.available_version,
                automatic: true,
            })?;
        }
        Ok(())
    }

    /// Downloads run as jobs of the host registry from here on.
    pub fn attach_jobs(&self, jobs: Arc<dyn JobSink>) {
        let _ = self.0.jobs.set(jobs);
    }

    pub(super) fn submit(&self, spec: JobSpec) -> Result<DownloadJob> {
        self.helper()?;
        let sink = self
            .0
            .jobs
            .get()
            // The store contract code busy depends on this text (contract.rs `classify`).
            .context("Epic downloads start once the host is ready. Retry")?;
        let records = sink.records("epic");
        let game_id = format!("epic:{}", spec.app_name);
        ensure!(
            !records
                .iter()
                .any(|r| !r.phase.finished() && r.game_id.as_deref() == Some(&game_id)),
            // The store contract code busy depends on this text (contract.rs `classify`).
            "An operation for this Epic game is already queued"
        );
        ensure!(
            records.iter().filter(|r| !r.phase.finished()).count() < 32,
            // The store contract code busy depends on this text (contract.rs `classify`).
            "Epic download queue is full"
        );
        let kind = match spec.kind.as_str() {
            "install" => JobKind::Download,
            "update" => JobKind::Update,
            "verify" => JobKind::Verify,
            "repair" => JobKind::Repair,
            "move" => JobKind::Move,
            "uninstall" => JobKind::Uninstall,
            "import" => JobKind::Import,
            _ => bail!("Unknown Epic operation"),
        };
        let game = self.game(&spec.app_name).ok();
        let record = sink.submit(
            kind,
            "epic",
            Some(game_id),
            game.as_ref()
                .map(|g| g.title.clone())
                .filter(|t| !t.is_empty()),
            game.and_then(|g| g.cover_url),
            serde_json::to_value(&spec)?,
        )?;
        Ok(download_job(&record))
    }

    /// Runs one registry job through Legendary. Partial downloads stay for the next attempt;
    /// returns `Stopped` once `stop` turns true. A cancelled job (phase `Cancelled`) only
    /// removes its partial data.
    pub async fn transfer(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> Result<Outcome, JobError> {
        let spec: JobSpec = serde_json::from_value(record.payload.clone())
            .map_err(|_| anyhow::anyhow!("Epic job details are invalid"))
            .and_then(|spec: JobSpec| valid_app(&spec.app_name).map(|()| spec))
            .map_err(|e| process::job_error(&e))?;
        if record.phase == JobPhase::Cancelled {
            self.discard_partial(&spec)
                .map_err(|e| process::job_error(&e))?;
            return Ok(Outcome::Stopped);
        }
        if *stop.borrow() {
            return Ok(Outcome::Stopped);
        }
        // Until Legendary's first progress line the job shows "Preparing".
        progress.send_modify(|current| {
            current.step = Some(steps::PREPARING.into());
            current.bytes_per_second = None;
            current.eta_seconds = None;
        });
        self.initialize()
            .await
            .map_err(|e| process::job_error(&e))?;
        let (tx, rx) = mpsc::channel(16);
        let forward = tokio::spawn(progress::forward(progress, rx));
        // This future always runs to completion. Dropping it on a stop could kill the
        // helper during metadata publication.
        let result = self.execute_job(&spec, stop.clone(), tx).await;
        let progress = forward.await.ok();
        self.stamp_partial_marker(&spec.app_name);
        if *stop.borrow() {
            return Ok(Outcome::Stopped);
        }
        let notice = result.map_err(|error| process::job_error(&error))?;
        // The transfer is done; the installed state is read back before the job finishes.
        if let Some(progress) = &progress {
            progress.send_modify(|current| {
                current.step = Some(steps::FINISHING.into());
                current.bytes_per_second = None;
                current.eta_seconds = None;
            });
        }
        self.refresh_installed(matches!(spec.kind.as_str(), "install" | "update"))
            .await
            .and_then(|library| {
                let game = library.games.into_iter().find(|game| game.app_name == spec.app_name);
                let installed = game.as_ref().filter(|game| game.installed);
                ensure!(
                    installed.is_some() != (spec.kind == "uninstall"),
                    "Legendary did not confirm the expected installation state. Sync your library and retry"
                );
                if spec.kind == "update" && let Some(game) = installed {
                    ensure!(game.available_version.is_none() || game.available_version == game.version, "The installed version is still out of date. Retry the update");
                }
                Ok(())
            })
            .map_err(|e| process::job_error(&e))?;
        let _ = std::fs::remove_file(self.partial_marker(&spec.app_name));
        Ok(Outcome::Completed(json!({ "message": notice })))
    }

    /// Notes on the marker of a new install that the job has stopped writing: the storage
    /// cleanup takes the game folder only while nothing was written in it after this.
    fn stamp_partial_marker(&self, app: &str) {
        if let Ok(marker) = std::fs::File::options()
            .write(true)
            .open(self.partial_marker(app))
        {
            let _ = marker.set_modified(std::time::SystemTime::now());
        }
    }

    pub(super) fn partial_marker(&self, app: &str) -> PathBuf {
        self.0
            .root
            .join("transfers")
            .join(app)
            .join("partial-install.json")
    }

    /// Cancel without keeping data: drop Legendary's resume checkpoint and, for a new
    /// install that never finished, the game folder this job created.
    pub(super) fn discard_partial(&self, spec: &JobSpec) -> Result<()> {
        if spec.kind == "move" {
            // A stopped move leaves at most its half copy beside the new folder.
            if let Some(half) = spec
                .install_dir
                .as_deref()
                .and_then(crate::relocate::half_copy)
                .filter(|half| std::fs::symlink_metadata(half).is_ok_and(|m| m.is_dir()))
            {
                std::fs::remove_dir_all(half)?;
            }
            return Ok(());
        }
        let transfer = self.0.root.join("transfers").join(&spec.app_name);
        if !transfer.is_dir() {
            return Ok(());
        }
        let _installation = files_lock(&transfer.join("operation.lock"))?;
        let marker = self.partial_marker(&spec.app_name);
        if let Some(folder) =
            read_json::<Value>(&marker)?.and_then(|v| v["path"].as_str().map(PathBuf::from))
        {
            let installed: BTreeMap<String, Value> =
                read_json(&self.0.root.join("legendary/installed.json"))?.unwrap_or_default();
            if folder.is_absolute()
                && !installed.contains_key(&spec.app_name)
                && std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
            {
                if !super::partial::unchanged_partial_folder(&folder, &marker) {
                    return Ok(());
                }
                std::fs::remove_dir_all(&folder)?;
            }
            std::fs::remove_file(&marker)?;
        }
        let resume = transfer.join("legendary/tmp");
        if std::fs::symlink_metadata(&resume).is_ok_and(|m| m.is_dir()) {
            std::fs::remove_dir_all(&resume)?;
        }
        Ok(())
    }

    /// Remembers the folder a new install is about to create, so a cancel that drops
    /// partial data removes only what this job wrote.
    pub(super) fn note_new_folder(
        &self,
        spec: &JobSpec,
        base: &Path,
        transfer: &Path,
    ) -> Result<()> {
        let marker = self.partial_marker(&spec.app_name);
        if marker.exists() {
            return Ok(());
        }
        let metadata: Option<Value> = read_json(
            &transfer
                .join("metadata")
                .join(format!("{}.json", spec.app_name)),
        )?;
        let Some(name) = metadata
            .as_ref()
            .and_then(|m| m["metadata"]["customAttributes"]["FolderName"]["value"].as_str())
            .filter(|n| {
                !n.is_empty() && !n.contains('/') && *n != "." && *n != ".." && !n.contains('\0')
            })
        else {
            return Ok(());
        };
        let folder = base.join(name);
        if !folder.exists() {
            write_json(&marker, &json!({ "path": folder }))?;
        }
        Ok(())
    }

    pub(super) async fn execute_job(
        &self,
        spec: &JobSpec,
        cancel: watch::Receiver<bool>,
        progress: mpsc::Sender<Reading>,
    ) -> Result<Option<String>> {
        let folder = || {
            spec.install_dir
                .as_deref()
                .context("Epic job details are invalid")
                .map(|dir| dir.to_string_lossy().into_owned())
        };
        let mut args: Vec<String> = match spec.kind.as_str() {
            // Legendary 0.21.1 checks the files and leaves `tmp/<app>.repair` when some fail.
            "verify" => vec!["verify".into(), spec.app_name.clone()],
            "import" => vec![
                "import".into(),
                spec.app_name.clone(),
                folder()?,
                "--skip-dlcs".into(),
            ],
            // MyGS moves the bytes first; Legendary only records the new base folder.
            "move" => vec![
                "move".into(),
                spec.app_name.clone(),
                spec.install_dir
                    .as_deref()
                    .and_then(Path::parent)
                    .context("Epic job details are invalid")?
                    .to_string_lossy()
                    .into_owned(),
                "--skip-move".into(),
            ],
            _ => vec![
                "install".into(),
                spec.app_name.clone(),
                "--yes".into(),
                "--skip-dlcs".into(),
                "--skip-sdl".into(),
            ],
        };
        if spec.kind == "update" {
            args.push("--update-only".into());
        }
        if spec.kind == "repair" {
            args.push("--repair".into());
        }
        let mut base = None;
        if spec.kind == "install" {
            let dir = self.install_base(spec.install_dir.clone())?;
            args.extend(["--base-path".into(), dir.to_string_lossy().into_owned()]);
            base = Some(dir);
        }
        if let Some(platform) = spec.platform.as_ref().filter(|_| {
            matches!(
                spec.kind.as_str(),
                "install" | "update" | "repair" | "import"
            )
        }) {
            args.extend(["--platform".into(), platform.clone()]);
        }
        let helper = self.helper()?;
        let transfer = self
            .0
            .root
            .join("transfers")
            .join(&spec.app_name)
            .join("legendary");
        // Legendary holds installed.json.lock throughout a transfer. Each app
        // gets its own metadata, authentication copy and durable resume files;
        // publication merges just this app after the helper has exited.
        let _installation = files_lock(&transfer.parent().unwrap().join("operation.lock"))?;
        if spec.kind == "uninstall" {
            return self
                .execute_uninstall_locked(spec, &helper, &transfer, cancel, progress)
                .await;
        }
        ensure!(
            crate::uninstall::UninstallPlan::load(transfer.parent().unwrap(), &spec.app_name)?
                .is_none(),
            // The store contract code busy depends on this text (contract.rs `classify`).
            "Finish the pending uninstall before installing or updating this game"
        );
        {
            let _guard = self.0.account_operation.lock().await;
            ensure!(!*cancel.borrow(), "Epic operation paused");
            prepare_transfer(&self.0.root.join("legendary"), &transfer)?;
            if let Some(base) = &base {
                self.note_new_folder(spec, base, &transfer)?;
            }
        }
        if spec.kind == "verify" {
            let _ = std::fs::remove_file(self.repair_file(&transfer, &spec.app_name));
        }
        let mut moved_from = None;
        if spec.kind == "move" {
            moved_from = self
                .move_bytes(spec, cancel.clone(), progress.clone())
                .await?;
        }
        // Once the bytes have moved, the record step finishes even if the job is cancelled.
        let (_keep, never) = watch::channel(false);
        let record_only = spec.kind == "move";
        // The token is never copied into the transfer; the run gets its own private directory.
        let result = self
            .legendary(ProcessRequest {
                executable: &helper,
                config_dir: &transfer,
                run_dir: None,
                args: &args,
                stdin: None,
                timeout: Duration::from_secs(24 * 60 * 60),
                cancel: Some(if record_only { never } else { cancel.clone() }),
                progress: Some(progress),
                capture_json: false,
            })
            .await;
        if result.is_ok() && (record_only || !*cancel.borrow()) {
            let _guard = self.0.account_operation.lock().await;
            publish_transfer(&self.0.root.join("legendary"), &transfer, spec)?;
        }
        if let (Err(_), Some(from)) = (&result, moved_from) {
            // Legendary still records the old folder: put the bytes back so the two agree.
            let target = spec
                .install_dir
                .clone()
                .context("Epic job details are invalid")?;
            tokio::task::spawn_blocking(move || {
                crate::relocate::move_tree(&target, &from, &|| false, &|_| {})
            })
            .await?
            .context("The game folder could not be moved back")?;
        }
        result?;
        // The job error maps this text to an integrity failure (process.rs `job_error`).
        ensure!(
            spec.kind != "verify" || !self.repair_file(&transfer, &spec.app_name).exists(),
            process::DAMAGED_GAME_FILES
        );
        Ok(None)
    }

    fn repair_file(&self, transfer: &Path, app: &str) -> PathBuf {
        transfer.join("tmp").join(format!("{app}.repair"))
    }

    /// Moves the installed folder to the job's `install_dir` before Legendary records it.
    /// A retry after the bytes moved finds them there and goes on to the record.
    /// Returns the old folder when the bytes are now at the target.
    async fn move_bytes(
        &self,
        spec: &JobSpec,
        cancel: watch::Receiver<bool>,
        progress: mpsc::Sender<Reading>,
    ) -> Result<Option<PathBuf>> {
        let target = spec
            .install_dir
            .clone()
            .context("Epic job details are invalid")?;
        let installed: BTreeMap<String, Value> =
            read_json(&self.0.root.join("legendary/installed.json"))?.unwrap_or_default();
        let from = installed
            .get(&spec.app_name)
            .and_then(|record| record["install_path"].as_str())
            .map(PathBuf::from)
            // The store contract code not-installed depends on this text (contract.rs `classify`).
            .context("This Epic game is not installed")?;
        absolute(&from, "Epic installation directory")?;
        if from == target {
            return Ok(None);
        }
        if !from.exists() && target.is_dir() {
            return Ok(Some(from));
        }
        let old = from.clone();
        tokio::task::spawn_blocking(move || {
            crate::relocate::move_tree(&from, &target, &|| *cancel.borrow(), &|fraction| {
                let _ = progress.try_send(Reading::Fraction(fraction.clamp(0.0, 1.0), None));
            })
        })
        .await??;
        Ok(Some(old))
    }

    /// Keep original uninstall authority until canonical registration removal is acknowledged.
    pub(super) async fn execute_uninstall_locked(
        &self,
        spec: &JobSpec,
        helper: &Path,
        transfer: &Path,
        cancel: watch::Receiver<bool>,
        progress: mpsc::Sender<Reading>,
    ) -> Result<Option<String>> {
        use crate::uninstall::UninstallPlan;
        let journal = transfer
            .parent()
            .context("Uninstall state is unavailable")?;

        async {
            let mut plan=UninstallPlan::load(journal,&spec.app_name)?;
            let installed=read_json_limited::<BTreeMap<String,Value>>(&self.0.root.join("legendary/installed.json"),crate::files::JSON_LIMIT)?.unwrap_or_default();
            let record=installed.get(&spec.app_name);
            if let Some(record)=record {
                let directory=record["install_path"].as_str().map(PathBuf::from).context("Epic installation path is unavailable")?;
                absolute(&directory,"Epic installation directory")?;
                if let Some(existing)=plan.as_ref() {
                    existing.validate_registration(record)?;
                    // The store contract code installation-changed depends on this text (contract.rs `classify`).
                    ensure!(existing.app()==spec.app_name && existing.install_dir().canonicalize()?==directory.canonicalize()?,"The registered installation changed. Review the unfinished uninstall before retrying");
                }
                {
                    let _guard=self.0.account_operation.lock().await;
                    prepare_transfer(&self.0.root.join("legendary"),transfer)?;
                }
                if plan.is_none() {
                    let bytes=self.legendary(ProcessRequest{executable:helper,config_dir:transfer,run_dir:None,args:&["list-files".into(),spec.app_name.clone(),"--json".into()],stdin:None,timeout:Duration::from_secs(90),cancel:Some(cancel.clone()),progress:None,capture_json:true}).await?;
                    let tags:Vec<String>=serde_json::from_value(record.get("install_tags").filter(|value|!value.is_null()).cloned().unwrap_or_else(||json!([]))).context("Epic installed file selection is invalid")?;
                    plan=Some(UninstallPlan::prepare_registered(journal,&spec.app_name,&directory,&bytes,&tags,record)?);
                }
            } else if plan.is_none() {return Ok(Some("Already uninstalled; existing files were retained".into()));}
            let mut plan=plan.context("Epic uninstall manifest is unavailable")?;
            ensure!(plan.registration_pinned(),"This uninstall has no verified registration identity. Review its retained files before continuing");
            let cancelled=cancel.clone();
            let (plan,summary)=tokio::task::spawn_blocking(move ||{
                let summary=plan.apply(&||*cancelled.borrow())?;
                Ok::<_,anyhow::Error>((plan,summary))
            }).await??;
            ensure!(!*cancel.borrow(),"Epic uninstall paused; original manifest retained");
            if record.is_some() {
                process::run(ProcessRequest{executable:helper,config_dir:transfer,run_dir:None,args:&["uninstall".into(),spec.app_name.clone(),"--yes".into(),"--keep-files".into(),"--skip-uninstaller".into()],stdin:None,timeout:Duration::from_secs(90),cancel:Some(cancel.clone()),progress:Some(progress),capture_json:false}).await?;
                ensure!(!*cancel.borrow(),"Epic uninstall paused; original manifest retained");
                let removed=read_json::<BTreeMap<String,Value>>(&transfer.join("installed.json"))?.context("Epic did not acknowledge registration removal")?;
                ensure!(!removed.contains_key(&spec.app_name),"Epic did not remove this game's registration; retry uninstall");
                let _guard=self.0.account_operation.lock().await;
                publish_transfer(&self.0.root.join("legendary"),transfer,spec)?;
                let canonical=read_json::<BTreeMap<String,Value>>(&self.0.root.join("legendary/installed.json"))?.unwrap_or_default();
                ensure!(!canonical.contains_key(&spec.app_name),"Epic registration publication did not finish; retry uninstall");
            }
            plan.complete()?;
            Ok(Some(format!("Removed {} original files; kept modified files, untracked files and Windows environments",summary.removed)))
        }.await
    }

    async fn refresh_installed(&self, refresh_catalog: bool) -> Result<EpicLibrary> {
        let _guard = self.0.account_operation.lock().await;
        let installed = self.json_command(&["list-installed", "--json"]).await?;
        let library = if refresh_catalog {
            let owned = self.json_command(&["list-games", "--json"]).await?;
            let mut library = merge_library(&owned, &installed)?;
            self.adopt_installed(&mut library, &installed)?;
            library
        } else {
            let mut library = discover_cached_library(&self.0.root)?;
            apply_installed(&mut library.games, &installed)?;
            library.games.retain(|g| g.installed || g.owner.is_none());
            library
        };
        write_json(&self.0.root.join("library.json"), &library)?;
        Ok(library)
    }

    pub async fn shutdown(&self) {
        self.0.stopping.store(true, Ordering::Relaxed);
    }

    /// Whether a shutdown stopped automatic updates (an install or sync resets it).
    pub fn stopping(&self) -> bool {
        self.0.stopping.load(Ordering::Relaxed)
    }

    /// An owner's install request lets automatic updates run again, as `request("install")`.
    pub(crate) fn resume_after_stop(&self) {
        self.0.stopping.store(false, Ordering::Relaxed);
    }

    /// Before an account change: no Epic job may run (the host cancels them first), and no
    /// transfer keeps a copy of the old session.
    pub(super) fn clear_transfer_sessions(&self) -> Result<()> {
        ensure!(
            self.0
                .jobs
                .get()
                .is_none_or(|sink| sink.records("epic").iter().all(|r| r.phase.finished())),
            // The store contract code busy depends on this text (contract.rs `classify`).
            "Cancel Epic downloads before changing the account"
        );
        if let Ok(transfers) = std::fs::read_dir(self.0.root.join("transfers")) {
            for entry in transfers.flatten() {
                let _ = std::fs::remove_file(entry.path().join("legendary/user.json"));
            }
        }
        Ok(())
    }
}

/// A registry record in the shape of the old `epic.downloads` list.
pub fn download_job(record: &JobRecord) -> DownloadJob {
    let completed = record.phase == JobPhase::Completed;
    DownloadJob {
        id: record.id.clone(),
        app_name: record.payload["app_name"]
            .as_str()
            .unwrap_or_default()
            .into(),
        kind: record.payload["kind"].as_str().unwrap_or("install").into(),
        state: mygs_downloads::legacy_state(&record.phase).into(),
        progress: if completed {
            Some(100.0)
        } else {
            record.progress.fraction.map(|f| f * 100.0)
        },
        message: record.payload["outcome"]["message"]
            .as_str()
            .filter(|_| completed)
            .map(str::to_owned)
            .or_else(|| (!completed).then(|| record.status.clone())),
    }
}

/// Takes the lock, waiting up to half a second: a child forked on another thread keeps a copy
/// of a just-released lock until its exec. A real other operation holds it far longer.
pub(super) fn files_lock(path: &Path) -> Result<mygs_library::content_lease::ContentLease> {
    let mut tries = 20;
    loop {
        match mygs_library::content_lease::ContentLease::write(path) {
            Err(_) if tries > 0 => {
                tries -= 1;
                std::thread::sleep(Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

pub(super) fn copy_state_file(source: &Path, destination: &Path, replace: bool) -> Result<()> {
    use std::{
        io::{Read, Write},
        os::unix::fs::OpenOptionsExt,
    };
    if !replace && destination.try_exists()? {
        return Ok(());
    }
    let mut input = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)?;
    ensure!(
        input.metadata()?.is_file() && input.metadata()?.len() <= 256 * 1024 * 1024,
        "Epic metadata file is not a bounded regular file"
    );
    let temporary = destination.with_extension(format!(
        "mygs-{}.tmp",
        NEXT_JOB.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        let copied = std::io::copy(
            &mut Read::by_ref(&mut input).take(256 * 1024 * 1024 + 1),
            &mut output,
        )?;
        ensure!(
            copied <= 256 * 1024 * 1024,
            "Epic metadata file is too large"
        );
        output.flush()?;
        output.sync_all()?;
        std::fs::rename(&temporary, destination)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

pub(super) fn copy_state_tree(source: &Path, destination: &Path, replace: bool) -> Result<()> {
    private_dir(destination)?;
    for (count, entry) in std::fs::read_dir(source)?.enumerate() {
        ensure!(
            count < 4096,
            "Epic metadata directory contains too many files"
        );
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().ends_with(b".lock") {
            continue;
        }
        let metadata = std::fs::symlink_metadata(entry.path())?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "Epic metadata contains a symbolic link"
        );
        if metadata.is_dir() {
            copy_state_tree(&entry.path(), &destination.join(name), replace)?;
        } else {
            copy_state_file(&entry.path(), &destination.join(name), replace)?;
        }
    }
    Ok(())
}

pub(super) fn prepare_transfer(canonical: &Path, transfer: &Path) -> Result<()> {
    crate::files::secure_tree(canonical)?;
    private_dir(transfer)?;
    crate::files::secure_tree(transfer)?;
    for entry in std::fs::read_dir(canonical)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().ends_with(b".lock") || name == "user.json" {
            continue;
        }
        let destination = transfer.join(&name);
        if entry.file_type()?.is_dir() {
            // Never replace a transfer's durable resume/repair checkpoints.
            copy_state_tree(&entry.path(), &destination, false)?;
        } else {
            copy_state_file(&entry.path(), &destination, true)?;
        }
    }
    // The token never stays in a transfer.
    let _ = std::fs::remove_file(transfer.join("user.json"));
    Ok(())
}

pub(super) fn publish_transfer(canonical: &Path, transfer: &Path, spec: &JobSpec) -> Result<()> {
    let _publication = files_lock(&canonical.join("installed.json.lock"))?;
    let Some(completed) = read_json::<BTreeMap<String, Value>>(&transfer.join("installed.json"))?
    else {
        return Ok(());
    };
    let mut installed: BTreeMap<String, Value> =
        read_json(&canonical.join("installed.json"))?.unwrap_or_default();
    if spec.kind == "uninstall" {
        installed.remove(&spec.app_name);
    } else {
        let record = completed
            .get(&spec.app_name)
            .context("Epic did not publish completed installation metadata")?;
        installed.insert(spec.app_name.clone(), record.clone());
    }
    // Manifests must be available before exposing their installed record.
    let manifests = transfer.join("manifests");
    if manifests.is_dir() {
        copy_state_tree(&manifests, &canonical.join("manifests"), false)?;
    }
    write_json(&canonical.join("installed.json"), &installed)
}

#[cfg(test)]
mod tests {
    use super::files_lock;
    use std::time::Duration;

    /// A lock released a moment later is taken: a child forked on another thread holds a
    /// copy of the lock until its exec, so the next job on the same game must not fail.
    #[test]
    fn a_lock_released_a_moment_later_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join("operation.lock");
        let held = files_lock(&path).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });
        files_lock(&path).expect("taken once the other holder lets go");
        release.join().unwrap();
    }

    #[test]
    fn a_lock_held_on_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state").join("operation.lock");
        let _held = files_lock(&path).unwrap();
        assert!(files_lock(&path).is_err());
    }
}
