//! The built-in stores' support downloads. Steam, Epic, GOG and Amazon are always
//! added; `<data>/mygs/stores.json` (versioned, 0600) still records
//! them. The content a store downloads (`StoreContent`) runs as one `tool_install` job of that
//! store, saved under `<data>/mygs/store-content/<store>/`.
//!
//! - `stores.available`: every built-in store with its content state and its download's
//!   progress.
//!
//! Ubisoft, EA and Rockstar are no longer stores. Host start drops them from
//! `stores.json` and cancels their unfinished support jobs; their shared environments stay on
//! disk.
use super::Shared;
use super::store_registry::{RESERVED_IDS, StoreRegistry};
use crate::operations::jobs;
use crate::operations::transfers::{Registry, WorkFuture, Worker};
use anyhow::{Context, Result, ensure};
use mygs_downloads::{ErrorCategory, JobError, JobKind, JobPhase, JobRecord, Outcome, Progress};
use mygs_extension::install::{Cancelled, Curl, Fetch};
use mygs_store_contract::{PinnedTool, StoreContent, StoreError, codes};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::watch;

const VERSION: u32 = 1;
/// The payload flag of a tools job the owner accepted at sign-in.
pub const SIGN_IN: &str = "signIn";
/// The payload field naming why a store's support was queued.
pub const REASON: &str = "reason";

/// Why a store's support is queued: only on the owner's ask or a game's need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    GameSetup,
    SignIn,
}

impl Reason {
    pub fn word(self) -> &'static str {
        match self {
            Self::GameSetup => "game-setup",
            Self::SignIn => "sign-in",
        }
    }
}
/// The stores that are always added, whatever `stores.json` says.
pub const DEFAULT_ADDED: [&str; 4] = ["steam", "epic", "gog", "amazon"];
/// The launcher stores MyGS no longer has, and the shared environments they made.
pub const REMOVED: [(&str, &str); 3] = [
    ("ubisoft", "ext-ubisoft-connect"),
    ("ea", "ext-ea-app"),
    ("rockstar", "ext-rockstar-launcher"),
];

#[derive(Serialize, Deserialize)]
struct AddedFile {
    version: u32,
    added: Vec<String>,
}

/// `store-not-added`: a store operation on a built-in store that is not added.
pub fn not_added() -> StoreError {
    StoreError::new(
        ErrorCategory::Conflict,
        codes::STORE_NOT_ADDED,
        "Add this store in Settings first",
    )
}

/// `store-support-required`: a sign-in before the store's pinned tools are downloaded.
pub fn support_required() -> StoreError {
    StoreError::new(
        ErrorCategory::Conflict,
        codes::STORE_SUPPORT_REQUIRED,
        "Download this store's support to sign in",
    )
}

/// The store downloads pinned tools and one is not in `folder` yet.
pub(crate) fn tools_missing(folder: &Path, content: &StoreContent) -> bool {
    matches!(content, StoreContent::Tools(tools) if !ready(folder, tools))
}

/// The folder a store's downloaded content lives in.
pub fn folder(shared: &Shared, store: &str) -> PathBuf {
    content_root(&shared.options.library.data_home).join(store)
}

fn content_root(data_home: &Path) -> PathBuf {
    mygs_library::layout::data(data_home).join("store-content")
}

/// The built-in stores as the host knows them: the registry, the jobs, the state file and
/// the content folders.
pub(crate) struct Added {
    pub stores: Arc<StoreRegistry>,
    pub jobs: Arc<Registry>,
    pub state: PathBuf,
    pub content: PathBuf,
}

impl Added {
    pub(crate) fn new(stores: Arc<StoreRegistry>, jobs: Arc<Registry>, data_home: &Path) -> Self {
        Self {
            stores,
            jobs,
            state: mygs_library::layout::data(data_home).join("stores.json"),
            content: content_root(data_home),
        }
    }

    pub(crate) fn of(shared: &Shared) -> Result<Self> {
        Ok(Self::new(
            shared.stores.store_registry()?,
            shared.stores.registry().clone(),
            &shared.options.library.data_home,
        ))
    }

    /// The built-in stores, in registration order.
    fn builtin(&self) -> Vec<String> {
        self.stores
            .all_ids()
            .into_iter()
            .map(|id| id.to_string())
            .filter(|id| RESERVED_IDS.contains(&id.as_str()))
            .collect()
    }

    /// Reads which stores are added and marks the others dormant. `DEFAULT_ADDED` is always
    /// added. A file that cannot be read leaves every store added. a file naming a
    /// removed launcher store is written again without it (idempotent; the file is only
    /// rewritten after it was read), and its environment, left on disk, is logged once then.
    pub(crate) fn load(&self, environments: &Path) {
        let builtin = self.builtin();
        let added = match jobs::read(&self.state).and_then(|value| match value {
            Some(value) => {
                let file: AddedFile = serde_json::from_value(value)?;
                ensure!(file.version == VERSION, "Unknown added stores version");
                let (removed, kept): (BTreeSet<String>, BTreeSet<String>) = file
                    .added
                    .into_iter()
                    .partition(|id| REMOVED.iter().any(|(gone, _)| gone == id));
                if !removed.is_empty() {
                    save(&self.state, &kept)?;
                    for id in removed {
                        let environment = REMOVED
                            .iter()
                            .find(|(gone, _)| *gone == id)
                            .map(|(_, environment)| *environment)
                            .unwrap_or_default();
                        let kept = environments.join(environment).exists();
                        mygs_library::log::line(
                            "stores",
                            &format!(
                                "{id} is no longer a store; removed from the added stores, environment {environment} left on disk={kept}"
                            ),
                        );
                    }
                }
                Ok(kept)
            }
            None => {
                let added = builtin
                    .iter()
                    .filter(|id| DEFAULT_ADDED.contains(&id.as_str()))
                    .cloned()
                    .collect();
                save(&self.state, &added)?;
                Ok(added)
            }
        }) {
            Ok(added) => added,
            Err(error) => {
                mygs_library::log::line(
                    "stores",
                    &format!("Added stores unreadable, all kept: {error:#}"),
                );
                builtin.iter().cloned().collect::<BTreeSet<_>>()
            }
        };
        for id in &builtin {
            let added = added.contains(id) || DEFAULT_ADDED.contains(&id.as_str());
            self.stores.set_added(id, added);
        }
    }

    /// Queues the store's content download unless it is there or already queued.
    pub(crate) fn queue_content(&self, id: &str, reason: Reason) -> Result<Option<String>> {
        let content = self.stores.policy(id)?.content;
        if matches!(content, StoreContent::None) {
            return Ok(None);
        }
        if let Some(job) = self.content_job(id).filter(|job| !job.phase.finished()) {
            return Ok(Some(job.id));
        }
        if self.ready(id, &content) {
            return Ok(None);
        }
        let (identity, _) = self.stores.declared(id)?;
        // Pinned tools download only when the owner accepts it; the job ends, never waits.
        let mut payload = json!({ REASON: reason.word() });
        if matches!(content, StoreContent::Tools(_)) {
            payload[SIGN_IN] = json!(true);
        }
        let record = self.jobs.submit(
            JobKind::ToolInstall,
            id,
            None,
            Some(format!("{} support", identity.name)),
            None,
            payload,
        )?;
        mygs_library::log::line(
            "stores",
            &format!("{id} support queued reason={}", reason.word()),
        );
        Ok(Some(record.id))
    }

    /// At host start nothing downloads: a store's support is queued only when the owner
    /// signs in or a game needs it. An unfinished support job without a reason, which an older
    /// build queued by itself, is cancelled before the workers run, as is an unfinished
    /// support job of a removed launcher store, which no worker runs any more.
    pub(crate) async fn cancel_unasked(&self) {
        for job in self.jobs.list() {
            let store = job.store.as_str();
            if job.kind == JobKind::ToolInstall
                && !job.phase.finished()
                && ((job.payload[REASON].is_null() && RESERVED_IDS.contains(&store))
                    || REMOVED.iter().any(|(gone, _)| *gone == store))
            {
                match self.jobs.cancel(&job.id, true).await {
                    Ok(_) => mygs_library::log::line(
                        "stores",
                        &format!("{} support job without a reason cancelled", job.store),
                    ),
                    Err(error) => mygs_library::log::line(
                        "stores",
                        &format!("{} support job kept: {error:#}", job.store),
                    ),
                }
            }
        }
    }

    /// The store's content is in place: every pinned tool.
    pub(crate) fn ready(&self, id: &str, content: &StoreContent) -> bool {
        match content {
            StoreContent::None => true,
            StoreContent::Tools(tools) => ready(&self.content.join(id), tools),
        }
    }

    /// One poll of a store's support download (the sign-in's `add_store` step): the
    /// first call (no `job`) queues the store's content; later calls follow that job, so a
    /// failed job stops the step instead of being queued again. Blocking.
    pub(crate) fn setup_step(&self, id: &str, job: Option<&str>, reason: Reason) -> Result<Value> {
        ensure!(
            self.builtin().iter().any(|store| store == id),
            "This store is not available on this host"
        );
        let job = match job {
            Some(job) => job.to_owned(),
            None => match self.queue_content(id, reason)? {
                Some(job) => job,
                None => return Ok(json!({"done": true})),
            },
        };
        let record = self
            .jobs
            .get(&job)
            .context("The store's setup job is gone")?;
        match record.phase {
            JobPhase::Completed => Ok(json!({"done": true})),
            // A failed support download posts its own notification.
            JobPhase::Failed => Err(StoreError::new(
                ErrorCategory::Conflict,
                codes::STORE_SUPPORT_FAILED,
                "The store's support could not be downloaded",
            )
            .into()),
            phase if phase.finished() => Err(StoreError::new(
                ErrorCategory::Conflict,
                codes::CLIENT_REQUIRED,
                "The store's support download was stopped",
            )
            .into()),
            _ => Ok(json!({"done": false, "job": job, "progress": record.progress.fraction})),
        }
    }

    /// The store's newest content job.
    fn content_job(&self, id: &str) -> Option<JobRecord> {
        self.jobs
            .list()
            .into_iter()
            .filter(|job| job.store == id && job.kind == JobKind::ToolInstall)
            .max_by_key(|job| (job.created, job.order))
    }

    /// Every built-in store: identity, `added`, and its content state (`none`, `ready`,
    /// `missing`, `downloading`, `failed`) with the download's progress and job.
    pub(crate) fn available(&self) -> Result<Value> {
        let mut list = vec![];
        for id in self.builtin() {
            let (identity, _) = self.stores.declared(&id)?;
            let job = self.content_job(&id);
            let declared = self.stores.policy(&id)?.content;
            let content = match &job {
                _ if matches!(declared, StoreContent::None) => "none",
                Some(job) if !job.phase.finished() => "downloading",
                _ if self.ready(&id, &declared) => "ready",
                Some(job) if job.phase == JobPhase::Failed => "failed",
                _ => "missing",
            };
            let unfinished = job.filter(|job| !job.phase.finished());
            list.push(json!({
                "id": id,
                "name": identity.name,
                "icon": identity.icon,
                "added": self.stores.is_added(&id),
                "content": content,
                "progress": unfinished.as_ref().and_then(|job| job.progress.fraction),
                "job": unfinished.map(|job| job.id),
            }));
        }
        Ok(json!({ "stores": list }))
    }
}

fn save(path: &Path, added: &BTreeSet<String>) -> Result<()> {
    jobs::persist(
        path,
        &AddedFile {
            version: VERSION,
            added: added.iter().cloned().collect(),
        },
    )
}

/// Every tool is in the folder. A tool is only moved there after its checksum matched.
fn ready(folder: &Path, tools: &[PinnedTool]) -> bool {
    tools.iter().all(|tool| {
        std::fs::symlink_metadata(folder.join(tool.name)).is_ok_and(|meta| meta.is_file())
    })
}

/// At host start: the content workers of every built-in store and which stores are added.
/// Nothing downloads here, whatever is added or missing.
pub(crate) async fn start(shared: &Arc<Shared>, stores: &Arc<StoreRegistry>) {
    let added = Added::new(
        stores.clone(),
        shared.stores.registry().clone(),
        &shared.options.library.data_home,
    );
    let environments =
        mygs_library::layout::data(&shared.options.library.data_home).join("environments");
    let added = super::blocking(move || {
        added.load(&environments);
        added
    })
    .await;
    // Before the workers, so an unasked job is cancelled before it can download.
    added.cancel_unasked().await;
    register_workers(&added, Arc::new(Curl));
}

pub(crate) fn register_workers(added: &Added, fetch: Arc<dyn Fetch + Send + Sync>) {
    for id in added.builtin() {
        let Ok(policy) = added.stores.policy(&id) else {
            continue;
        };
        let StoreContent::Tools(tools) = policy.content else {
            continue;
        };
        let worker: Arc<dyn Worker> = Arc::new(ContentWorker {
            tools,
            folder: added.content.join(&id),
            fetch: fetch.clone(),
        });
        added
            .jobs
            .register_worker(&id, JobKind::ToolInstall, worker);
    }
}

/// Downloads a store's pinned tools into its content folder.
struct ContentWorker {
    tools: Vec<PinnedTool>,
    folder: PathBuf,
    fetch: Arc<dyn Fetch + Send + Sync>,
}

impl Worker for ContentWorker {
    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let cancelled = record.phase == JobPhase::Cancelled;
        let sign_in = record.payload[SIGN_IN] == true;
        let (tools, folder, fetch) = (self.tools.clone(), self.folder.clone(), self.fetch.clone());
        Box::pin(async move {
            // A stopped download leaves nothing behind, so a cancel has nothing to clean.
            if cancelled {
                return Ok(Outcome::Completed(Value::Null));
            }
            let finished = tokio::task::spawn_blocking(move || {
                fetch_tools(&tools, &folder, fetch.as_ref(), &progress, &|| {
                    *stop.borrow()
                })
            })
            .await
            .map_err(|_| job_error(&anyhow::anyhow!("Store support download stopped")))?
            .map_err(|error| {
                let mut error = job_error(&error);
                // The sign-in waits on this job: it ends Failed, never retries or waits.
                if sign_in {
                    error.category = ErrorCategory::Internal;
                }
                error
            })?;
            Ok(if finished {
                Outcome::Completed(Value::Null)
            } else {
                Outcome::Stopped
            })
        })
    }

    fn keeps_partial_data(&self) -> bool {
        false
    }
}

/// Fetches every missing tool into `folder`, checking each against its pin before it is
/// moved into place. False when stopped.
fn fetch_tools(
    tools: &[PinnedTool],
    folder: &Path,
    fetch: &dyn Fetch,
    progress: &watch::Sender<Progress>,
    stopped: &dyn Fn() -> bool,
) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    mygs_runners::create_directory_no_symlinks(folder)?
        .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    let count = tools.len().max(1) as f64;
    let mut done = 0u64;
    for (index, tool) in tools.iter().enumerate() {
        let target = folder.join(tool.name);
        if ready(folder, std::slice::from_ref(tool)) {
            continue;
        }
        ensure!(tool.url.starts_with("https://"), "Invalid store tool pin");
        // Removed on drop, so a failed or stopped download leaves nothing.
        let temporary = tempfile::Builder::new()
            .prefix(".download-")
            .tempfile_in(folder)?;
        let report = |bytes: u64| {
            progress.send_replace(Progress {
                done: Some(done + bytes),
                fraction: Some(index as f64 / count),
                ..Progress::default()
            });
        };
        match fetch.file_progress(tool.url, temporary.path(), tool.limit, &report, stopped) {
            Err(error) if error.is::<Cancelled>() => return Ok(false),
            result => result.context("Store tool download failed")?,
        }
        if stopped() {
            return Ok(false);
        }
        let digest = sha256_file(temporary.path())?;
        ensure!(
            digest == tool.sha256,
            "Store tool {} checksum mismatch",
            tool.name
        );
        done += std::fs::metadata(temporary.path())?.len();
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o755))?;
        temporary.persist(&target)?;
    }
    progress.send_replace(Progress {
        done: Some(done),
        fraction: Some(1.0),
        ..Progress::default()
    });
    Ok(true)
}

fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn job_error(error: &anyhow::Error) -> JobError {
    let text = format!("{error:#}");
    let (category, message) = if text.contains("checksum") {
        (ErrorCategory::Integrity, "Retry the download")
    } else if text.contains("download failed") || text.contains("curl") {
        (ErrorCategory::Temporary, "Network error")
    } else {
        (
            ErrorCategory::Internal,
            "Store support could not be saved; check available space, then retry",
        )
    };
    JobError {
        retry_after: None,
        category,
        code: None,
        message: message.into(),
        cause: mygs_library::log::redact(&text).into_owned(),
        input: None,
    }
}

/// `stores.available`.
pub async fn handle(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    super::store_ops::reply(dispatch(shared, request))
}

fn dispatch(shared: &Arc<Shared>, request: &Map<String, Value>) -> Result<Value> {
    ensure!(
        request.get("hostId").is_none_or(|id| id == "local"),
        "Stores are managed on this device only"
    );
    Added::of(shared)?.available()
}

#[cfg(test)]
#[path = "store_content_tests.rs"]
mod tests;
