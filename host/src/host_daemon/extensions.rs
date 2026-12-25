//! `extensions.*` control ops: the emulators installed on this machine (list, inspect, install,
//! remove) and their settings through the adapter. Control is the local owner's socket;
//! nothing here is reachable by a paired device (they get the read-only
//! `/mygs/v1/extensions` route).
use super::control::{host_busy, host_busy_without_change};
use super::{Shared, blocking};
use mygs_extension::agreed::{Agreed, ReleaseChanged};
use mygs_extension::install::{Curl, Fetch, Installer, Method, Summary, parse_repo_url};
use mygs_extension::manifest::valid_id;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;

/// Where installs read from. Production is GitHub over curl and git; tests point it at a
/// fixture.
#[derive(Clone)]
pub struct InstallerConfig {
    pub fetch: Arc<dyn Fetch + Send + Sync>,
    pub api: String,
    pub raw: String,
    pub clone_base: String,
    pub download_prefix: String,
    pub git_protocols: String,
    /// When the daily update loop checks (the loop is always on; `MYGS_EXTENSION_UPDATE_CHECKS=off`
    /// turns it off).
    pub checks: super::extension_updates::CheckTiming,
    /// When the game update loop checks extension games (`game_updates`): every 6 hours.
    pub game_checks: super::extension_updates::CheckTiming,
    /// GitHub's rate limit, shared by every check of this host.
    pub backoff: super::extension_updates::Backoff,
    /// Test hook: simulate a crash after a recomp update swaps its game files.
    #[cfg(debug_assertions)]
    pub crash_after_recomp_swap: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl Default for InstallerConfig {
    fn default() -> Self {
        let github = Installer::new(Default::default(), Curl);
        Self {
            fetch: Arc::new(Curl),
            api: github.api,
            raw: github.raw,
            clone_base: github.clone_base,
            download_prefix: github.download_prefix,
            git_protocols: github.git_protocols,
            checks: Default::default(),
            game_checks: super::game_updates::timing(),
            backoff: Default::default(),
            #[cfg(debug_assertions)]
            crash_after_recomp_swap: None,
        }
    }
}

/// `Fetch` through the shared handle.
pub struct SharedFetch(Arc<dyn Fetch + Send + Sync>);

impl Fetch for SharedFetch {
    fn bytes(&self, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
        self.0.bytes(url, limit)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> anyhow::Result<()> {
        self.0.file(url, dest, limit)
    }
    fn file_progress(
        &self,
        url: &str,
        dest: &Path,
        limit: u64,
        progress: &dyn Fn(u64),
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        self.0.file_progress(url, dest, limit, progress, cancelled)
    }
}

pub(super) fn extension_log(line: &str) {
    mygs_library::log::line("extensions", line);
}

impl InstallerConfig {
    pub(super) fn installer(&self, root: &Path) -> Installer<SharedFetch> {
        let mut i = Installer::new(root.to_path_buf(), SharedFetch(self.fetch.clone()));
        i.api = self.api.clone();
        i.raw = self.raw.clone();
        i.clone_base = self.clone_base.clone();
        i.download_prefix = self.download_prefix.clone();
        i.git_protocols = self.git_protocols.clone();
        i.log = Some(extension_log);
        #[cfg(debug_assertions)]
        {
            i.crash_after_recomp_swap = self.crash_after_recomp_swap.clone();
        }
        i
    }
}

pub(super) fn fail(error: impl std::fmt::Display) -> Value {
    json!({"ok": false, "error": format!("{error:#}")})
}

/// The contract code of a refused install, inspect, update or rollback, for the direct reply and
/// for a job.
pub(super) fn install_code(e: &anyhow::Error) -> Option<&'static str> {
    use mygs_extension::install::{self as refusal, PackageRefused};
    use mygs_store_contract::codes;
    if let Some(why) = e.downcast_ref::<PackageRefused>() {
        return Some(match why {
            PackageRefused::Checksum => codes::RELEASE_CHECKSUM_MISMATCH,
            PackageRefused::Archive => codes::RELEASE_ARCHIVE_UNSAFE,
            PackageRefused::AppImage => codes::RECOMP_APPIMAGE_REFUSED,
        });
    }
    let released = e.downcast_ref::<refusal::NoPackage>().map(|n| n.released);
    let found = [
        (e.is::<refusal::OldProtocol>(), codes::UPDATE_REQUIRED),
        (e.is::<ReleaseChanged>(), codes::RELEASE_CHANGED),
        (released == Some(false), codes::RELEASE_MISSING),
        (released == Some(true), codes::RELEASE_PACKAGE_MISSING),
        (
            e.is::<refusal::ManifestMissing>(),
            codes::EXTENSION_MANIFEST_MISSING,
        ),
        (
            e.is::<refusal::ChecksumMissing>(),
            codes::RELEASE_CHECKSUM_MISSING,
        ),
        (e.is::<refusal::IdTaken>(), codes::EXTENSION_ID_TAKEN),
        (
            e.is::<refusal::RecompFileMissing>(),
            codes::RECOMP_FILE_MISSING,
        ),
        (
            e.is::<refusal::RecompFileChanged>(),
            codes::RECOMP_FILE_CHANGED,
        ),
        (e.is::<refusal::RecompFilesKept>(), codes::RECOMP_FILES_KEPT),
        (
            e.is::<refusal::RecompFolderTaken>(),
            codes::RECOMP_FOLDER_TAKEN,
        ),
        (
            e.is::<refusal::RecompRollbackUnsupported>(),
            codes::RECOMP_ROLLBACK_UNSUPPORTED,
        ),
    ];
    found.into_iter().find_map(|(is, code)| is.then_some(code))
}

/// A failed install, inspect, update or rollback: a contract code for the known refusals,
/// otherwise the error's sentence.
pub(super) fn install_failure(e: anyhow::Error) -> Value {
    use mygs_store_contract::codes;
    let Some(code) = install_code(&e) else {
        // Typed when it carries a code (`store-id-reserved`), else the sentence.
        return super::errors::failure(&e);
    };
    // The text form, since the bridge drops other fields beside an `error` object.
    if let Some(changes) = super::recomp_changes::changes(&e) {
        let mut reply = super::extension_sources::refused(code);
        reply["changes"] = changes;
        return reply;
    }
    let message = format!("{e:#}");
    let category = codes::category(code).expect("a contract code has a category");
    let error = mygs_store_contract::StoreError::new(category, code, &message);
    super::errors::typed_reply(&error, &message, None)
}

const BUSY: &str = "A game already owns this host.";

/// The typed refusal while a game owns the host (`busy`).
pub(super) fn busy_reply() -> Value {
    super::errors::typed_reply(&super::errors::host_busy(BUSY), BUSY, None)
}
const CHANGING: &str = "Another extension change is running.";

/// Marks an extension change as active (`host_busy` is true meanwhile) until dropped.
pub(super) struct Changing {
    shared: Arc<Shared>,
    admitted: bool,
}

impl Drop for Changing {
    fn drop(&mut self) {
        self.shared
            .extension_changing
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if self.admitted {
            self.shared.stores.registry().retry_deferred();
        }
    }
}

/// Sets the change flag first, then checks for a game, so any start (local or remote) is
/// either already visible to the check or sees the flag. Shutdown never waits for it.
pub(super) async fn begin_change(shared: &Arc<Shared>) -> Result<Changing, Value> {
    use std::sync::atomic::Ordering;
    let _starting = shared.local_start.lock().await;
    if shared
        .extension_changing
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(fail(CHANGING));
    }
    let mut changing = Changing {
        shared: shared.clone(),
        admitted: false,
    };
    let probe = shared.clone();
    if blocking(move || host_busy_without_change(&probe)).await {
        return Err(busy_reply());
    }
    changing.admitted = true;
    Ok(changing)
}

pub(super) async fn busy(shared: &Arc<Shared>) -> bool {
    let shared = shared.clone();
    blocking(move || host_busy(&shared)).await
}

pub(super) fn text<'a>(request: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    request
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 2048)
}

/// The install summary shown before the user confirms: what is installed, from where, and
/// the commands that will run.
fn summary_json(url: &str, s: &Summary) -> Value {
    let m = &s.manifest;
    let kind = s.method.kind();
    let method = match &s.method {
        Method::Release {
            name, size, sha256, ..
        } => json!({"kind": kind, "asset": name, "size": size, "sha256": sha256}),
        Method::Source { missing } => {
            let source = m.install.source.as_ref();
            json!({
                "kind": kind,
                "submodules": source.is_some_and(|s| s.submodules),
                "depends": source.map(|s| s.depends.clone()).unwrap_or_default(),
                "missing": missing,
                "build": source.map(|s| s.build.clone()).unwrap_or_default(),
                "stage": source.map(|s| s.stage.clone()).unwrap_or_default(),
            })
        }
        Method::Local { .. } => json!({"kind": kind}),
        Method::Recomp { asset, sha256, .. } => {
            let programs = s.recomp_programs.clone().unwrap_or_default();
            let mut all = programs.prepare.clone();
            for program in &programs.start {
                if !all.contains(program) {
                    all.push(program.clone());
                }
            }
            json!({
                "kind": kind,
                "asset": asset.name,
                "size": asset.size,
                "sha256": sha256,
                "programs": all,
                "prepare": programs.prepare,
                "start": programs.start,
            })
        }
    };
    let mut summary = json!({
        "url": url,
        "owner": s.repo.owner,
        "repo": s.repo.repo,
        "tag": s.release_tag(),
        "commit": s.commit,
        "id": m.id,
        "name": m.name,
        "version": m.version,
        "license": m.license,
        "method": method,
        "prerelease": s.prerelease,
        "agreed": s.agreed(),
    });
    if m.recomp {
        summary["kind"] = json!("recomp");
    }
    summary
}

pub(super) async fn handle(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    match kind {
        "extensions.list" => {
            shared.library.ensure_loaded().await;
            let mut list = shared.library.0.lock().await.extension_list();
            list["ok"] = json!(true);
            let sources = shared.sources.clone();
            blocking(move || {
                sources.add_store_sources(&mut list);
                list
            })
            .await
        }
        "extensions.inspect" => inspect(shared, request).await,
        "extensions.install" => install(shared, request).await,
        "extensions.install_local" => install_local(shared, request).await,
        "extensions.remove" => remove(shared, request).await,
        "extensions.check_updates" => check_updates(shared, request).await,
        "extensions.rollback" => rollback(shared, request).await,
        "extensions.releases" => super::extension_updates::releases(shared, request).await,
        "extensions.install_release" => {
            super::extension_jobs::install_release(shared, request).await
        }
        "extensions.set_channel" => super::extension_updates::set_channel(shared, request).await,
        "extensions.skip_update" => super::extension_updates::skip_update(shared, request).await,
        "extensions.set_enabled" => set_enabled(shared, request).await,
        "extensions.icon" => icon(shared, request).await,
        k if k.starts_with("extensions.sources.") || k.starts_with("extensions.store.") => {
            super::extension_sources::handle(shared, k, request).await
        }
        _ => fail("unknown-request"),
    }
}

/// The summary of a repository (`url`), of one release of it (`url` and `tag`), or of one release
/// of an installed extension's repository (`id` and `tag`).
pub(super) async fn inspect(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let word = |key: &str| text(request, key).map(str::to_owned);
    let (id, url, tag) = (word("id"), word("url"), word("tag"));
    match (&id, &url) {
        (None, None) => return fail("Enter a repository URL."),
        (None, Some(_)) => {}
        (Some(id), None) if valid_id(id) && tag.is_some() => {}
        _ => return fail("Invalid request."),
    }
    // An app that does not send this cannot mark a test release, so it is not given one.
    let tests = match request.get("test_releases") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return fail("Invalid request."),
    };
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let result = blocking({
        move || {
            let installer = config.installer(&root);
            let (repo, url) = match (id, url) {
                (Some(id), _) => {
                    let source = installer.source(&id).ok_or_else(|| {
                        anyhow::anyhow!("This emulator was not installed from a repository.")
                    })?;
                    (source.repo()?, source.url)
                }
                (None, url) => {
                    let url = url.unwrap_or_default();
                    (parse_repo_url(&url)?, url)
                }
            };
            let summary = match tag {
                Some(tag) => installer.prepare_release_with(&repo, &tag)?,
                None if tests => installer.prepare(&url)?,
                None => installer.prepare_stable(&url)?,
            };
            let installed = installer
                .current(&summary.manifest.id)
                .ok()
                .flatten()
                .map(|(m, _)| m.version);
            // The add dialog offers channels and versions; a failed list still allows the
            // install of what was inspected.
            let releases = installer
                .read_releases_for(&summary.repo, &summary.manifest, None)
                .map_err(|e| {
                    if e.downcast_ref::<mygs_extension::install::RateLimited>()
                        .is_some()
                    {
                        "rate-limited"
                    } else {
                        "unreachable"
                    }
                });
            Ok::<_, anyhow::Error>((url, summary, installed, releases))
        }
    })
    .await;
    match result {
        Ok((url, summary, installed, releases)) => {
            let mut s = summary_json(&url, &summary);
            s["installed_version"] = json!(installed);
            let mut reply = json!({"ok": true, "summary": s, "runs_as_user": true});
            match releases {
                // An app that cannot mark test releases gets none of a project with only those.
                Ok(list) if tests || list.tests.is_empty() => {
                    reply["channels"] = json!(list.channels);
                    let offered = list.newest_test().map(|r| r.tag.clone());
                    reply["releases"] = json!(list.choices(offered.as_deref()));
                }
                Ok(_) => {
                    reply["channels"] =
                        json!(mygs_extension::channels::ChannelInfo::of(&summary.manifest));
                    reply["releases"] = json!([]);
                }
                Err(code) => {
                    reply["channels"] =
                        json!(mygs_extension::channels::ChannelInfo::of(&summary.manifest));
                    reply["releases"] = json!([]);
                    reply["error"] = json!(code);
                }
            }
            reply
        }
        Err(e) => install_failure(e),
    }
}

/// Installs only what the owner agreed to (`agreed` of the inspected summary), and with an
/// explicit `confirm_runs_as_user`.
pub(super) async fn install(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    if request.get("confirm_runs_as_user") != Some(&json!(true)) {
        return fail("Confirm that the emulator's code runs as your user.");
    }
    let Some(url) = text(request, "url").map(str::to_owned) else {
        return fail("Inspect the emulator first.");
    };
    let Some(agreed) = request.get("agreed").and_then(Agreed::read) else {
        return install_failure(ReleaseChanged.into());
    };
    let accept = match super::recomp_changes::accept_file(request) {
        Ok(file) => file.map(str::to_owned),
        Err(e) => return fail(e),
    };
    // One install or removal at a time.
    let _installing = shared.install_lock.lock().await;
    // Local starts are refused (not queued) while the package is prepared and installed.
    // Shutdown does not wait: the staging is atomic (renamed into place at the end), so an
    // install cut off by the exit leaves nothing active.
    let _changing = match begin_change(shared).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    let repair = match request.get("repair") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return fail("Invalid request."),
    };
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let locations_file =
        mygs_library::layout::data(&shared.options.library.data_home).join("locations.json");
    let prepared = {
        let (root, config) = (root.clone(), config.clone());
        let url = url.clone();
        blocking(move || {
            let installer = config.installer(&root);
            let summary = installer.prepare(&url)?;
            super::store_registry::refuse_reserved(&summary.manifest.id)?;
            agreed.check(&summary, false)?;
            // A repair brings back the installed files, not others of the same version.
            let installed = installer.source(&summary.manifest.id).filter(|_| repair);
            anyhow::ensure!(installed.is_none_or(|s| s.is(&agreed)), ReleaseChanged);
            Ok::<_, anyhow::Error>(summary)
        })
        .await
    };
    let summary = match prepared {
        Ok(s) => s,
        Err(e) => return install_failure(e),
    };
    let id = summary.manifest.id.clone();
    let sources = shared.sources.clone();
    let from = match request.get("store").filter(|s| !s.is_null()).cloned() {
        None => None,
        Some(store) => {
            let (sources, id) = (sources.clone(), id.clone());
            match blocking(move || sources.check_install(&store, &url, &id)).await {
                Ok(source) => Some(source),
                Err(code) => return super::extension_sources::refused(code),
            }
        }
    };
    // A repair keeps the folder path: stop the old adapter before the swap deletes the page
    // cache.
    if repair {
        super::extension_store::detach(shared, &id).await;
        stop_adapter(shared, &id).await;
    }
    let host = shared.clone();
    let result = blocking(move || {
        let mut installer = config.installer(&root);
        installer.recomp_accepted =
            super::recomp_changes::accepted(&host, &summary, accept.as_deref());
        if summary.manifest.recomp {
            if !repair {
                super::storage_control::prepare_download(
                    &host.options.library,
                    host.stores.store_registry()?.as_ref(),
                    &summary.manifest.id,
                    &super::game_folders::recomp_folder(&summary.manifest.id),
                    None,
                )?;
            }
            let (install, data) = super::game_folders::recomp_roots(
                &locations_file,
                &root,
                &summary.manifest.id,
                &mygs_extension::install::repo_identity(&summary.repo),
            )?;
            installer.recomp_install = Some(install);
            installer.recomp_data = Some(data);
        }
        if repair {
            installer.repair(&summary)
        } else {
            installer.install(&summary)
        }
        .inspect_err(|e| super::recomp_changes::remember(&host, &summary, e))?;
        super::recomp_changes::forget(&host, &summary);
        Ok::<_, anyhow::Error>((summary.manifest.id, summary.manifest.version))
    })
    .await;
    match result {
        Ok((id, version)) => {
            if repair {
                // The folder keeps its path, so the supervisor would keep the replaced files.
                stop_adapter(shared, &id).await;
                shared.library.0.lock().await.clear_page(&id);
            }
            // A repair without `store` keeps where the extension came from.
            if from.is_some() || !repair {
                let id = id.clone();
                blocking(move || sources.record_install(&id, from.as_deref())).await;
            }
            installed(shared, &id).await;
            json!({"ok": true, "id": id, "version": version})
        }
        Err(e) => {
            if repair {
                super::extension_store::attach(shared, &id).await;
            }
            install_failure(e)
        }
    }
}

/// What follows a finished install, repair or rollback of `id`.
async fn installed(shared: &Arc<Shared>, id: &str) {
    shared.library.reload_because("extension").await;
    super::extension_updates::after_change(shared, id).await;
    super::extension_store::attach(shared, id).await;
    super::extension_setup::after_install(shared, id);
    shared.reload.notify_one();
}

/// Installs the package tree in a folder on this machine (`path`), for extension development
/// and tests, with the checks of a release install and the same confirmation. Its source is
/// `local`: no update checks.
async fn install_local(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    if request.get("confirm_runs_as_user") != Some(&json!(true)) {
        return fail("Confirm that the extension's code runs as your user.");
    }
    let Some(path) = text(request, "path").map(std::path::PathBuf::from) else {
        return fail("Choose the extension's folder.");
    };
    let _installing = shared.install_lock.lock().await;
    let _changing = match begin_change(shared).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let result = blocking(move || {
        let installer = config.installer(&root);
        let summary = installer.prepare_local(&path)?;
        super::store_registry::refuse_reserved(&summary.manifest.id)?;
        installer.install(&summary)?;
        Ok::<_, anyhow::Error>(summary)
    })
    .await;
    match result {
        Ok(summary) => {
            let id = summary.manifest.id.clone();
            installed(shared, &id).await;
            json!({"ok": true, "id": id, "version": summary.manifest.version,
                "summary": summary_json("", &summary), "runs_as_user": true})
        }
        Err(e) => install_failure(e),
    }
}

/// Removes the package of this machine's install. The data folder stays unless `delete_data`
/// is `true`.
pub(super) async fn remove(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let Some(id) = text(request, "id")
        .filter(|id| valid_id(id))
        .map(str::to_owned)
    else {
        return fail("Unknown emulator.");
    };
    let delete_data = match request.get("delete_data") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return fail("Invalid request."),
    };
    let _removing = shared.install_lock.lock().await;
    let _changing = match begin_change(shared).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    // Its store goes first: its jobs stop while the adapter is still there.
    super::extension_store::detach(shared, &id).await;
    // The reload below drops the supervisor (and so the adapter) of a removed package.
    let (removed, gone) = {
        let id = id.clone();
        blocking(move || {
            let installer = config.installer(&root);
            let removed = installer.remove(&id, delete_data);
            (removed, installer.gone(&id))
        })
        .await
    };
    if let Err(e) = &removed {
        mygs_library::log::line(
            "extension",
            &format!(
                "{id}: removal stopped gone={gone}: {}",
                mygs_library::log::redact(&format!("{e:#}"))
            ),
        );
        if !gone {
            super::extension_store::attach(shared, &id).await;
            return fail(e);
        }
    }
    // A removal that stopped half way ends here too: the library no longer lists the extension,
    // so nobody could ask again.
    // The account secrets of a removed extension go with it; its data folder may stay.
    let secrets =
        super::extension_secrets::ExtensionSecrets::new(shared.options.extension_secrets.clone());
    let owner = id.clone();
    if let Err(e) = blocking(move || secrets.forget(&owner)).await {
        mygs_library::log::line(
            "extension",
            &format!("{id}: could not clear its secrets: {e:#}"),
        );
    }
    // Nothing is left to update.
    shared
        .notifications
        .resolve_key(&format!("extension-update:{id}"));
    shared.library.reload_because("extension").await;
    shared.reload.notify_one();
    let host = shared.clone();
    blocking(move || super::ask_control::settle(&host)).await;
    match removed {
        Ok(()) => json!({"ok": true}),
        Err(e) => fail(e),
    }
}

/// Stop the adapter process of `id` (it starts again on the next call).
async fn stop_adapter(shared: &Arc<Shared>, id: &str) {
    let supervisor = shared.library.0.lock().await.supervisor(id);
    if let Some(supervisor) = supervisor {
        supervisor.stop().await;
    }
}

/// A valid, installed extension id from the request.
pub(super) fn installed_id(request: &Map<String, Value>) -> Result<String, Value> {
    let id = text(request, "id")
        .filter(|id| valid_id(id))
        .ok_or_else(|| fail("Unknown emulator."))?;
    Ok(id.to_owned())
}

/// What `check_updates` reports for one emulator.
fn update_json(info: &mygs_extension::install::UpdateInfo) -> Value {
    json!({"available": info.available, "version": info.version, "tag": info.tag, "channel": info.channel, "prerelease": info.prerelease, "agreed": info.agreed, "checked_at": info.checked_at})
}

/// Ask the recorded repository of one or all emulators for their latest version. Never
/// installs. An emulator without `.source.json` is skipped; one whose check fails keeps its
/// last answer and reports the error.
pub(super) async fn check_updates(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let one = match request.get("id") {
        None | Some(Value::Null) => None,
        Some(_) => match installed_id(request) {
            Ok(id) => Some(id),
            Err(e) => return e,
        },
    };
    if super::extension_updates::playing(shared).await {
        return fail(super::extension_updates::PLAYING);
    }
    shared.library.ensure_loaded().await;
    let known = shared.library.0.lock().await.extension_ids();
    let ids = match &one {
        Some(id) if !known.contains(id) => return fail("The emulator is not installed."),
        Some(id) => vec![id.clone()],
        None => known,
    };
    // Serialized with installs, so the cache is not written while a package is replaced.
    let _checking = shared.install_lock.lock().await;
    let mut updates = Map::new();
    for id in ids {
        match super::extension_updates::check_one(shared, &id).await {
            Ok(Some(info)) => {
                updates.insert(id, update_json(&info));
            }
            Ok(None) => {
                updates.insert(id, Value::Null);
            }
            Err(e) if one.is_some() => return fail(e.message),
            Err(e) => {
                mygs_library::log::line(
                    "host",
                    &format!("myhost: update check of {id}: {}", e.message),
                );
                updates.insert(id, json!({"error": e.message, "code": e.code}));
            }
        }
    }
    json!({"ok": true, "updates": updates})
}

/// Switch to the previous version.
async fn rollback(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let id = match installed_id(request) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let _changing_lock = shared.install_lock.lock().await;
    let _changing = match begin_change(shared).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    super::extension_store::detach(shared, &id).await;
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let attempted = id.clone();
    let result = blocking(move || {
        let installer = config.installer(&root);
        anyhow::ensure!(installer.installed(&id), "The emulator is not installed.");
        anyhow::ensure!(
            installer.previous(&id).is_some(),
            "There is no previous version."
        );
        installer.rollback(&id).map(|v| (id, v))
    })
    .await;
    match result {
        Ok((id, version)) => {
            installed(shared, &id).await;
            json!({"ok": true, "id": id, "version": version})
        }
        Err(e) => {
            super::extension_store::attach(shared, &attempted).await;
            install_failure(e)
        }
    }
}

/// Disable or enable an emulator. A disabled one lists no games, starts no adapter and refuses
/// launches; its settings stay readable and editable.
async fn set_enabled(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let id = match installed_id(request) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let Some(enabled) = request.get("enabled").and_then(Value::as_bool) else {
        return fail("Invalid request.");
    };
    // The games must be known before they are hidden.
    shared.library.ensure_loaded().await;
    let _changing_lock = shared.install_lock.lock().await;
    let _changing = match begin_change(shared).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    if !enabled && shared.library.0.lock().await.is_disabled(&id) {
        // Already disabled: the remembered games stay as they are.
        return json!({"ok": true});
    }
    let root = shared.options.library.extensions.clone();
    let config = shared.options.installer.clone();
    let games = if enabled {
        Vec::new()
    } else {
        shared.library.0.lock().await.game_ids_of(&id)
    };
    let changed = id.clone();
    let result = blocking(move || {
        let installer = config.installer(&root);
        // Never narrower than what is already remembered.
        let mut games = games;
        if !enabled {
            games.extend(installer.disabled_games(&changed));
            games.sort();
            games.dedup();
        }
        installer.set_enabled(&changed, enabled)?;
        installer.remember_games(&changed, &games)
    })
    .await;
    match result {
        Ok(()) => {
            shared.library.reload_because("extension").await;
            if enabled {
                super::extension_store::attach(shared, &id).await;
            } else {
                super::extension_store::detach(shared, &id).await;
                let host = shared.clone();
                blocking(move || super::ask_control::settle(&host)).await;
            }
            shared.reload.notify_one();
            json!({"ok": true})
        }
        Err(e) => fail(e),
    }
}

/// `{"content_type", "data": base64}` of an icon.
async fn icon(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let id = match installed_id(request) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let Some(key) = text(request, "key").filter(|k| crate::host_library::valid_key(k)) else {
        return fail("not-found");
    };
    match shared.library.icon(&id, key).await {
        Some(icon) => {
            json!({"ok": true, "content_type": icon.content_type, "data": crate::host_library::base64(&icon.data)})
        }
        None => fail("not-found"),
    }
}
