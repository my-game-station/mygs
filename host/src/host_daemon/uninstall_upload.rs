//! Progress goes up before an uninstall removes the game: once the files are gone
//! no store can upload it any more. It is the first step of the store's own uninstall job, so
//! the job's order, a host restart and Cancel hold for it too.
//!
//! Only when the store says that nothing but this host's saves changed. An upload that fails or
//! takes too long never stops the uninstall: the saves and their question stay. Cancel stops the
//! uninstall before anything went, and so does a Play or an install meanwhile, for good: the
//! journal says so then, and it is looked at before each start of the store's own job.
use super::uninstall_saves::{self, Choice, Pending, Question};
use super::{Shared, blocking};
use crate::operations::transfers::{PrepareFuture, WorkFuture, Worker};
use mygs_downloads::{JobError, JobKind, JobPhase, JobRecord, Outcome, Progress};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::{sync::watch, task::JoinHandle, time::Instant};

/// How soon an answer that needs no upload lets the uninstall go on.
const POLL: Duration = Duration::from_millis(250);

/// One upload of a game at a time, and no Windows setup goes while one reads it. A thread that
/// waits holds no other lock.
pub(super) fn gate(game: &str) -> Arc<Mutex<()>> {
    static GATES: Mutex<BTreeMap<String, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    super::lock(&GATES).entry(game.into()).or_default().clone()
}

/// A store's uninstall worker with the upload before it.
pub(super) struct UploadFirst {
    pub(super) shared: Weak<Shared>,
    pub(super) inner: Arc<dyn Worker>,
}

/// What a test does to its host (by address) between two looks at the journal.
#[cfg(test)]
type Between = (usize, Box<dyn FnOnce() + Send>);
#[cfg(test)]
pub(super) static BETWEEN_LOOKS: Mutex<Vec<Between>> = Mutex::new(Vec::new());

enum Before {
    /// Nothing of an upload runs any more.
    Over,
    /// The uninstall goes on while the store still uploads.
    Runs(JoinHandle<()>),
    /// The job was cancelled or the host stops.
    Stopped,
    /// The game was played or installed again.
    Back,
}

impl Worker for UploadFirst {
    fn prepare(&self, record: &JobRecord) -> PrepareFuture {
        self.inner.prepare(record)
    }

    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let (shared, inner, record) = (self.shared.clone(), self.inner.clone(), record.clone());
        Box::pin(async move {
            let before = match shared.upgrade() {
                Some(shared) if record.phase != JobPhase::Cancelled => {
                    match upload(&shared, &record, &progress, stop.clone()).await {
                        // The last look, right before the store removes anything: a Play can come
                        // between any two looks of the upload.
                        Before::Over | Before::Runs(_) if back(&shared, &record).await => {
                            Before::Back
                        }
                        before => before,
                    }
                }
                _ => Before::Over,
            };
            let mut running = match before {
                Before::Stopped => return Ok(Outcome::Stopped),
                Before::Back => return end(shared, record, stop).await,
                Before::Over => None,
                Before::Runs(upload) => Some(upload),
            };
            let result = inner.start(&record, progress.clone(), stop.clone()).await;
            // A store refuses to remove files its own upload still reads: once more after it. It may
            // have ended since the refusal.
            if result.is_err()
                && let Some(upload) = running.as_mut()
            {
                let mut cancel = stop.clone();
                tokio::select! {
                    biased;
                    () = stopped(&mut cancel) => return Ok(Outcome::Stopped),
                    _ = upload => {
                        if let Some(shared) = shared.upgrade()
                            && back(&shared, &record).await
                        {
                            return end(Arc::downgrade(&shared), record, stop).await;
                        }
                        return inner.start(&record, progress, stop).await;
                    }
                }
            }
            result
        })
    }

    fn keeps_partial_data(&self) -> bool {
        self.inner.keeps_partial_data()
    }
}

/// Until the job is cancelled or paused, or the host stops.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// `uninstall_saves::game_back` off the async threads.
async fn back(shared: &Arc<Shared>, record: &JobRecord) -> bool {
    let (shared, record) = (shared.clone(), record.clone());
    blocking(move || uninstall_saves::game_back(&shared, &record)).await
}

/// Cancels the job itself, so no later host start goes on with it.
async fn end(
    shared: Weak<Shared>,
    record: JobRecord,
    mut stop: watch::Receiver<bool>,
) -> Result<Outcome, JobError> {
    mygs_library::log::line("uninstall", "ended: the game is back");
    if let Some(shared) = shared.upgrade() {
        let registry = shared.stores.registry().clone();
        let cancel = tokio::spawn(async move { registry.cancel(&record.id, true).await });
        tokio::select! {
            () = stopped(&mut stop) => {}
            // It waits for this worker, so it only ends first when it fails; the job fails too.
            _ = cancel => {}
        }
    }
    Ok(Outcome::Stopped)
}

async fn upload(
    shared: &Arc<Shared>,
    record: &JobRecord,
    progress: &watch::Sender<Progress>,
    mut stop: watch::Receiver<bool>,
) -> Before {
    // The uninstall writes its journal entry right after the job is queued.
    drop(uninstall_saves::BEGIN.lock().await);
    let entry = || {
        let (shared, job) = (shared.clone(), record.id.clone());
        blocking(move || uninstall_saves::entry_of(&shared, &job))
    };
    let wanted = |found: &Option<(String, Pending)>| {
        found.as_ref().is_some_and(|(_, p)| {
            !p.ended
                && p.question == Some(Question::NotUploaded)
                && p.choice != Some(Choice::Delete)
        })
    };
    let found = entry().await;
    if found.is_none() && back(shared, record).await {
        return Before::Back;
    }
    let uploads = wanted(&found);
    if !uploads && retries(shared, record).next().is_none() {
        return Before::Over;
    }
    let mut work = tokio::spawn(run(shared.clone(), record.clone(), found, uploads));
    if !uploads {
        return Before::Runs(work);
    }
    progress.send_modify(|now| now.step = Some(mygs_store_contract::steps::PREPARING.into()));
    let deadline = Instant::now() + shared.options.timing.uninstall_upload;
    loop {
        tokio::select! {
            _ = &mut work => {
                let back = back(shared, record).await;
                return if back { Before::Back } else { Before::Over };
            }
            () = stopped(&mut stop) => return Before::Stopped,
            _ = tokio::time::sleep(POLL) => {}
        }
        if back(shared, record).await {
            return Before::Back;
        }
        if Instant::now() >= deadline {
            mygs_library::log::line("uninstall", "progress not uploaded in time; going on");
            return Before::Runs(work);
        }
        #[cfg(test)]
        {
            let mut all = super::lock(&BETWEEN_LOOKS);
            let own = all
                .iter()
                .position(|(host, _)| *host == Arc::as_ptr(shared) as usize);
            if let Some(own) = own {
                all.swap_remove(own).1();
            }
        }
        // Delete saves needs no upload.
        if !wanted(&entry().await) {
            return Before::Runs(work);
        }
    }
}

/// The game's upload retries that run or wait.
fn retries(shared: &Shared, uninstall: &JobRecord) -> impl Iterator<Item = JobRecord> {
    let game = uninstall.game_id.clone();
    let jobs = shared.stores.registry().list().into_iter();
    jobs.filter(move |job| {
        job.kind == JobKind::CloudUpload && !job.phase.finished() && job.game_id == game
    })
}

/// Waits for the game's upload retry or ends it, then uploads if the entry `found` wants it.
async fn run(
    shared: Arc<Shared>,
    uninstall: JobRecord,
    found: Option<(String, Pending)>,
    uploads: bool,
) {
    let Some((game, pending)) = found else { return };
    let runtime = tokio::runtime::Handle::current();
    blocking(move || {
        // A retry that still runs reads the saves as well.
        let gate = gate(&game);
        let _one = super::lock(&gate);
        // One that runs is never cut off in the middle of a transfer. Ending one that waits
        // takes nothing from what its store keeps as not uploaded, so a retry comes again.
        while let Some(retry) = retries(&shared, &uninstall).next() {
            if retry.phase == JobPhase::Running {
                std::thread::sleep(POLL);
                continue;
            }
            let ended = shared.stores.registry().cancel(&retry.id, true);
            if let Err(error) = runtime.block_on(ended) {
                uninstall_saves::log("upload retry not ended", &error);
                break;
            }
        }
        if uploads {
            uninstall_saves::upload_before(&shared, &game, pending);
        }
    })
    .await;
}
