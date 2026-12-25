//! The job worker: the adapter's `--job` program and `job.finished`, run in the host's queue.
//! The payload is the one the extension's queued jobs carry, `{"location", "store"}`.
use crate::check::{Notes, Place};
use crate::files;
use crate::gog::error;
use crate::gogdl::{self, AuthRun, INCOMPLETE};
use crate::library::{Record, word};
use crate::store::Gog;
use mygs_store_contract::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) struct Worker {
    pub gog: Arc<Gog>,
    pub action: JobAction,
}

/// The adapter's job payload under `store`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Payload {
    title: Option<String>,
    platform: Option<Platform>,
    folder: Option<String>,
    lang: Option<String>,
    bytes: Option<u64>,
    build: Option<String>,
    source: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct Job {
    #[serde(default)]
    location: Option<PathBuf>,
    store: Payload,
}

fn mismatch() -> StoreError {
    error(codes::JOB_MISMATCH, "This job is not a GOG job")
}

/// Progress as bytes of the planned size when it is known, else as a fraction.
fn report(progress: &dyn ProgressSink, total: Option<u64>, percent: f64) {
    let fraction = percent / 100.0;
    progress.report(match total.filter(|t| *t > 0) {
        Some(total) => JobProgress {
            done: Some((total as f64 * fraction) as u64),
            total: Some(total),
            fraction: Some(fraction),
            ..Default::default()
        },
        None => JobProgress {
            fraction: Some(fraction),
            ..Default::default()
        },
    });
}

/// How often a download goes on by itself after gogdl's writer failed for no known reason.
const WRITER_TRIES: u64 = 5;

/// gogdl ended well, but listed files are missing or have another size.
fn incomplete(game: &str, broken: &BTreeSet<String>, message: &str) -> StoreError {
    let some: Vec<&str> = broken.iter().take(5).map(String::as_str).collect();
    let detail = format!("{} files, such as {}", broken.len(), some.join(", "));
    mygs_library::log::line(
        "gogdl",
        &format!("game={game} ended without all its files: {detail}"),
    );
    error(codes::INTEGRITY, message).with_detail(detail)
}

/// The notes that keep gogdl from a wrong update cannot be written.
fn notes_error(cause: std::io::Error) -> StoreError {
    let failed = if cause.kind() == std::io::ErrorKind::StorageFull {
        error(codes::STORAGE_FULL, "Free space or choose another folder")
    } else {
        error(codes::STORAGE, "Check folder permissions")
    };
    failed.with_detail(format!("gogdl's notes: {cause}"))
}

fn completed() -> StoreResult<JobOutcome> {
    Ok(JobOutcome::Completed(json!({})))
}

impl Worker {
    /// Where gogdl puts installer data. Every run names it: a repair without it looks for the
    /// files under a relative path and never ends.
    fn support(&self, game: &str) -> PathBuf {
        self.gog.data.join("support").join(game)
    }

    /// gogdl's arguments for a game that is in `folder`.
    fn in_folder(
        &self,
        command: &str,
        game: &str,
        platform: Platform,
        folder: &Path,
    ) -> Vec<OsString> {
        let mut args: Vec<OsString> = [command, game, "--platform", word(platform), "--path"]
            .map(Into::into)
            .into();
        let support = self.support(game);
        args.extend([folder.into(), "--support".into(), support.into()]);
        args
    }

    /// The error of a download. After a failed writer it goes on by itself, not without end.
    fn download_error(&self, game: &str, failed: StoreError) -> StoreError {
        if failed.code != codes::INTEGRITY {
            return failed;
        }
        let marker = self.gog.partial(game);
        let mut started: Value = files::read(&marker).ok().flatten().unwrap_or_default();
        let tries = started["writer_failed"].as_u64().unwrap_or(0) + 1;
        let mut code = codes::CONNECTION_REQUIRED;
        if tries >= WRITER_TRIES || !started.is_object() {
            code = codes::INTEGRITY;
        } else {
            started["writer_failed"] = json!(tries);
            if let Err(e) = files::write(&marker, &started) {
                return e;
            }
        }
        error(code, "The game's files could not be written. Try again").with_detail(failed.detail)
    }

    /// gogdl with `args`, the command first, and the account's auth file, its progress lines
    /// reported. Tokens it refreshed are kept after (`job.finished`). `None` when it was stopped.
    fn gogdl(
        &self,
        game: &str,
        (folder, platform): (&Path, Platform),
        args: Vec<OsString>,
        total: Option<u64>,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<Option<gogdl::Ran>> {
        let gog = &*self.gog;
        let run = AuthRun::new(&gog.data, Some(&gog.token()?))?;
        let mut argv: Vec<OsString> = vec!["--auth-config-path".into(), run.auth_file().into()];
        report(progress, total, 0.0);
        let place = Place {
            folder,
            support: &self.support(game),
            linux: platform == Platform::Linux,
        };
        let operation = args[0].to_string_lossy().into_owned();
        argv.extend(args);
        let notes = Notes::open(&place, operation == "repair").map_err(notes_error)?;
        let ran = gogdl::run(
            &gog.gogdl,
            &argv,
            &gog.data,
            &gog.gogdl_config(),
            stop,
            &mut |line| {
                if let Some(percent) = gogdl::percent(line) {
                    report(progress, total, percent);
                }
            },
        );
        if let Err(e) = notes.close(ran.as_ref().is_ok_and(|ran| ran.finished())) {
            mygs_library::log::line(
                "gogdl",
                &format!("notes of finished files not settled: {e}"),
            );
        }
        let ran = ran?;
        gog.finish_run(&run)?;
        if ran.stopped {
            return Ok(None);
        }
        if !ran.finished() {
            return Err(gogdl::failure(&operation, &ran));
        }
        Ok(Some(ran))
    }

    fn record_path(&self, game: &str) -> StoreResult<(Record, PathBuf)> {
        let record = self
            .gog
            .record(game)?
            .ok_or_else(|| error(codes::NOT_INSTALLED, "The game is not installed"))?;
        // Never act on a path that is not a game folder MyGS could have chosen.
        if !record.path.is_absolute() || record.path.components().count() < 3 {
            return Err(error(
                codes::INTEGRITY,
                "The installed record names no game folder",
            ));
        }
        let path = record.path.clone();
        Ok((record, path))
    }

    fn download(
        &self,
        game: &str,
        location: Option<PathBuf>,
        payload: Payload,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        let gog = &*self.gog;
        let location = location.ok_or_else(|| error(codes::STORAGE, "No game location"))?;
        let (Some(platform), Some(folder)) = (payload.platform, payload.folder.as_deref()) else {
            return Err(mismatch());
        };
        if folder.is_empty() || folder.contains('/') || folder == "." || folder == ".." {
            return Err(mismatch());
        }
        let dir = location.join(folder);
        let marker = gog.partial(game);
        // A folder this job did not start is not downloaded over, nor removed on cancel; one
        // an uninstall left with the player's files is, and keeps them.
        if !gog.may_fill(game, &dir) {
            return Err(crate::store::folder_there());
        }
        std::fs::create_dir_all(&location).map_err(files::storage)?;
        // Another folder at the path, or a marker that cannot tell: what is there was there.
        let earlier = gog.started(game, &dir).unwrap_or_default();
        if !own_files::is_marked(&earlier, &dir) {
            // The new marker hides the folder it names, such as one on a drive that is away.
            if earlier["identity"]
                .as_str()
                .is_some_and(|identity| !own_files::made_at(identity, &dir))
            {
                gog.keep_left_alone(game, &dir, &earlier)?;
            }
            let mut started = own_files::mark_folder(&dir)?;
            started["version"] = json!(files::VERSION);
            files::write(&marker, &started)?;
        }
        let lang = payload.lang.clone().unwrap_or_else(|| "*".into());
        let support = self.support(game);
        let mut args: Vec<OsString> = ["download", game, "--platform", word(platform)]
            .into_iter()
            .chain(["--skip-dlcs", "--path"])
            .map(Into::into)
            .collect();
        args.extend([
            location.into_os_string(),
            "--support".into(),
            support.into(),
        ]);
        if lang != "*" {
            args.extend(["--lang".into(), lang.clone().into()]);
        }
        if gog.record(game)?.is_none() {
            gog.forget_manifest(game)?;
        }
        let at = (dir.as_path(), platform);
        let Some(ran) = self
            .gogdl(game, at, args, payload.bytes, progress, stop)
            .map_err(|e| self.download_error(game, e))?
        else {
            return Ok(JobOutcome::Stopped);
        };
        let record = Record {
            path: dir.clone(),
            platform,
            lang: Some(lang),
            build: payload.build,
            title: payload.title,
            bytes: payload.bytes,
        };
        let mut listed = gog.current_files(game, &record, &NeverStop);
        // gogdl writes its own record of the build last. A Linux one is also the list.
        let recorded = match platform {
            Platform::Linux => listed.is_ok(),
            _ => gogdl::manifest(&gog.gogdl_config(), game).is_file(),
        };
        if !recorded || own_files::is_empty_folder(&dir) {
            mygs_library::log::line(
                "gogdl",
                &format!(
                    "download game={game} exited 0 without the game; last lines: {}",
                    ran.tail.join(" | ")
                ),
            );
            return Err(error(
                codes::STORE_FAILED,
                "gogdl finished without the game",
            ));
        }
        // The download wrote every listed file, so none of them can differ by the player's hand:
        // what is not whole is fetched again.
        if let Ok(files) = &listed
            && !files.cut_off(&dir, false).is_empty()
        {
            let args = self.in_folder("repair", game, platform, &dir);
            let again = self
                .gogdl(game, at, args, payload.bytes, progress, stop)
                .map_err(|e| self.download_error(game, e))?;
            if again.is_none() {
                return Ok(JobOutcome::Stopped);
            }
            // A Linux repair may have brought a newer build; a Windows one keeps to the same.
            if platform == Platform::Linux {
                listed = gog.current_files(game, &record, &NeverStop);
            }
            let broken = listed.as_ref().map(|files| files.cut_off(&dir, true));
            if !broken.as_ref().is_ok_and(BTreeSet::is_empty) {
                let message = "Some of the game's files did not arrive. Try again";
                return Err(incomplete(game, &broken.unwrap_or_default(), message));
            }
        }
        gog.set_record(game, Some(record.clone()))?;
        files::remove(&marker)?;
        gog.note_installed(game, &record, listed);
        completed()
    }

    /// An update, or a repair (which is also the check of the files). Both count only once the
    /// build's listed files are there with their sizes. When GOG gives no list, gogdl's own word
    /// counts and the log says so.
    fn change(
        &self,
        action: JobAction,
        game: &str,
        store: &Payload,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        let gog = &*self.gog;
        let (mut record, path) = self.record_path(game)?;
        let update = action == JobAction::Update;
        let command = if update { "update" } else { "repair" };
        let args = self.in_folder(command, game, record.platform, &path);
        let at = (path.as_path(), record.platform);
        let total = store.bytes.or(record.bytes);
        let before = update
            .then(|| gog.note_update(game, &record, stop))
            .flatten();
        let known = gog.saved(game, &record).unwrap_or_default();
        if self.gogdl(game, at, args, total, progress, stop)?.is_none() {
            return Ok(JobOutcome::Stopped);
        }
        let listed = gog.current_files(game, &record, &NeverStop);
        let broken = match (&listed, &before) {
            (Ok(after), _) if !update => after.cut_off(&path, true),
            (Ok(after), Some(before)) => before.broken_by_update(&path, after),
            // An update always leaves a Linux build with files in its record.
            (Err(_), _) if update && record.platform == Platform::Linux => {
                return Err(incomplete(game, &BTreeSet::new(), INCOMPLETE));
            }
            (listed, _) => {
                let build = match listed {
                    Ok(_) => "the build before it",
                    Err(_) => "the installed build",
                };
                mygs_library::log::line(
                    "gogdl",
                    &format!("{command} game={game}: no file list of {build}, files not checked"),
                );
                known.still_broken(&path, listed.as_ref().ok(), !update)
            }
        };
        let whole = listed.is_ok() && broken.is_empty();
        let build = if update {
            store.build.clone()
        } else {
            gog.update_to(game, &record)
        };
        gog.note_installed(game, &record, listed);
        if !broken.is_empty() {
            let failed = incomplete(game, &broken, INCOMPLETE);
            gog.note_broken(game, &record, broken, build);
            return Err(failed);
        }
        if build.is_some() && (update || whole) {
            record.build = build;
            gog.set_record(game, Some(record))?;
        }
        completed()
    }

    /// The run after a cancelled download without its data: only the folder this job started
    /// is removed, and of one that was there before it only what the job added. Another folder
    /// at its path (a drive mounted since) is left alone.
    fn cleanup(&self, game: &str, location: Option<PathBuf>, payload: &Payload) -> StoreResult<()> {
        let gog = &*self.gog;
        let marker = gog.partial(game);
        if !marker.exists() || gog.record(game)?.is_some() {
            return Ok(());
        }
        if let (Some(location), Some(folder)) = (location, payload.folder.as_deref())
            && !folder.is_empty()
            && !folder.contains('/')
            && folder != ".."
            && let dir = location.join(folder)
            && let Some(started) = gog.started(game, &dir)
        {
            match serde_json::from_value(started["kept"].clone()) {
                _ if !own_files::is_marked(&started, &dir) => {
                    mygs_library::log::line(
                        "gog",
                        &format!(
                            "cancelled download game={game}: its folder is away or not the one it made, left alone"
                        ),
                    );
                    gog.keep_left_alone(game, &dir, &started)?;
                }
                Ok(kept) => {
                    let swept = own_files::remove_added(&dir, &kept, &NeverStop)?;
                    if swept.failed > 0 {
                        return Err(files::storage("part of the download could not be removed"));
                    }
                    gog.keep_folder(game, &dir)?;
                }
                Err(_) if started["kept"].is_null() => files::remove_tree(&dir)?,
                Err(_) => return Err(files::storage("the download's marker is damaged")),
            }
        }
        files::remove_tree(&gog.data.join("support").join(game))?;
        files::remove(&marker)
    }

    fn import(&self, game: &str, payload: Payload) -> StoreResult<JobOutcome> {
        let gog = &*self.gog;
        let source = payload
            .source
            .ok_or_else(|| error(codes::SOURCE_REQUIRED, "Choose the folder of the game"))?;
        // `import` reads the folder only; the account's file is passed when signed in.
        let token = gog.signed_in()?.then(|| gog.token()).transpose()?;
        let run = AuthRun::new(&gog.data, token.as_ref())?;
        let args: Vec<OsString> = vec![
            "--auth-config-path".into(),
            run.auth_file().into(),
            "import".into(),
            source.clone().into(),
        ];
        let stop = gogdl::Deadline(std::time::Instant::now() + std::time::Duration::from_secs(120));
        let ran = gogdl::run(
            &gog.gogdl,
            &args,
            &gog.data,
            &gog.gogdl_config(),
            &stop,
            &mut |_| {},
        )?;
        let found: Value = serde_json::from_slice(&ran.stdout).unwrap_or_default();
        if !ran.ok() || found["appName"] != game {
            return Err(error(
                codes::INTEGRITY,
                "This folder does not hold this game",
            ));
        }
        let platform = match found["platform"].as_str() {
            Some("linux") => Platform::Linux,
            _ => Platform::Windows,
        };
        let record = Record {
            path: source,
            platform,
            lang: found["installedLanguage"].as_str().map(str::to_owned),
            build: found["buildId"].as_str().map(str::to_owned),
            title: payload.title,
            bytes: None,
        };
        // gogdl's manifest tells the files of the copy it installed, not of this one.
        if gog
            .record(game)?
            .is_none_or(|old| old.path != record.path || old.build != record.build)
        {
            gog.forget_manifest(game)?;
        }
        gog.forget_list(game)?;
        gog.set_record(game, Some(record))?;
        completed()
    }

    fn move_to(
        &self,
        game: &str,
        location: Option<PathBuf>,
        progress: &dyn ProgressSink,
    ) -> StoreResult<JobOutcome> {
        let (mut record, from) = self.record_path(game)?;
        let location = location
            .ok_or_else(|| error(codes::INVALID_REQUEST, "Choose where to move the game"))?;
        let checked = move_target(&from, &location)?;
        report(progress, None, 0.0);
        moved(&from, &checked.target, checked.same_disk)?;
        record.path = checked.target;
        self.gog.set_record(game, Some(record))?;
        report(progress, None, 100.0);
        completed()
    }
}

struct NeverStop;
impl StopSignal for NeverStop {
    fn stopped(&self) -> bool {
        false
    }
}
impl mygs_library::sweep::Stop for NeverStop {
    fn stop(&self) -> bool {
        false
    }
}

fn moved(from: &Path, to: &Path, same_disk: bool) -> StoreResult<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(files::storage)?;
    }
    if same_disk && std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // Another disk: copy, then remove the source only after the copy finished.
    let copied = std::process::Command::new("cp")
        .arg("-a")
        .arg("--")
        .arg(from)
        .arg(to)
        .stdin(std::process::Stdio::null())
        .status();
    if !copied.is_ok_and(|s| s.success()) {
        let _ = std::fs::remove_dir_all(to);
        return Err(error(codes::STORAGE, "The game could not be copied there"));
    }
    files::remove_tree(from)
}

impl JobWorker for Worker {
    fn run(
        &self,
        job: &JobInput,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        let game = job.game.as_str();
        if job.action != self.action || !crate::valid_id(game) {
            return Err(mismatch());
        }
        let Job { location, store } =
            serde_json::from_value(job.payload.clone()).map_err(|_| mismatch())?;
        mygs_library::log::line(
            "gog",
            &format!(
                "job {:?} game={game} cancelled={}",
                job.action, job.cancelled
            ),
        );
        if job.cancelled {
            if job.action == JobAction::Download && !job.keep_data {
                self.cleanup(game, location, &store)?;
            }
            return completed();
        }
        if stop.stopped() {
            return Ok(JobOutcome::Stopped);
        }
        match job.action {
            JobAction::Download => {
                let ended = self.download(game, location, store, progress, stop);
                if !matches!(ended, Ok(JobOutcome::Completed(_)))
                    && let Err(e) = self.gog.drop_empty_download(game)
                {
                    mygs_library::log::line(
                        "gog",
                        &format!("empty download not cleared game={game}: {}", e.detail),
                    );
                }
                ended
            }
            action @ (JobAction::Update | JobAction::Verify | JobAction::Repair) => {
                self.change(action, game, &store, progress, stop)
            }
            JobAction::Move => self.move_to(game, location, progress),
            JobAction::Uninstall => {
                let (record, path) = self.record_path(game)?;
                let mut removed = own_files::Removed::default();
                if std::fs::symlink_metadata(&path).is_ok() {
                    let own = match self.gog.own_files(game, &record, stop) {
                        Err(_) if stop.stopped() => return Ok(JobOutcome::Stopped),
                        own => own?,
                    };
                    removed = own_files::remove_own_files(
                        &path,
                        &own.files,
                        own.begun,
                        &mut || self.gog.begin_uninstall(game, &own),
                        stop,
                    )?;
                    if removed.stopped {
                        return Ok(JobOutcome::Stopped);
                    }
                    for name in crate::own::records() {
                        let record = path.join(name);
                        if std::fs::symlink_metadata(&record).is_ok_and(|meta| meta.is_dir()) {
                            files::remove_tree(&record)?;
                        } else {
                            files::remove(&record)?;
                        }
                    }
                    removed.kept = own_files::remove_empty_folders(&path)?;
                    if removed.kept > 0 {
                        self.gog.keep_folder(game, &path)?;
                    }
                }
                files::remove_tree(&self.gog.data.join("support").join(game))?;
                // A marker a crash left would let the next cancelled download take newer files.
                files::remove(&self.gog.partial(game))?;
                self.gog.set_record(game, None)?;
                self.gog.forget_manifest(game)?;
                self.gog.forget_list(game)?;
                mygs_library::log::line(
                    "gog",
                    &format!(
                        "uninstalled game={game} removed={} kept={}",
                        removed.removed, removed.kept
                    ),
                );
                Ok(JobOutcome::Completed(json!({"message": removed.message()})))
            }
            JobAction::Import => self.import(game, store),
        }
    }
}
