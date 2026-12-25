//! The registry's record files, and a running job's progress written beside the registry's lock.
use super::{Shared, State, jobs};
use anyhow::Result;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

/// One record's file. The state's lock gives each write its turn, and a write without that lock
/// (progress) is dropped when a later turn was already written.
#[derive(Default)]
pub(super) struct RecordFile {
    /// The last turn given.
    turns: AtomicU64,
    /// The last turn written; held during the write.
    written: Mutex<u64>,
}
impl RecordFile {
    pub(super) fn turn(&self) -> u64 {
        self.turns.fetch_add(1, Ordering::SeqCst) + 1
    }
    /// Runs `write` unless a later turn is already written. Whether it ran.
    pub(super) fn write(&self, turn: u64, write: impl FnOnce() -> Result<()>) -> Result<bool> {
        let mut written = jobs::lock(&self.written);
        if turn < *written {
            return Ok(false);
        }
        write()?;
        *written = turn;
        Ok(true)
    }
    /// Holds up every write until the guard is dropped, as a stalled disk does.
    #[cfg(test)]
    pub(super) fn stall(&self) -> std::sync::MutexGuard<'_, u64> {
        jobs::lock(&self.written)
    }
    #[cfg(test)]
    pub(super) fn turns(&self) -> u64 {
        self.turns.load(Ordering::SeqCst)
    }
}

impl Shared {
    pub(super) fn file(&self, id: &str) -> Arc<RecordFile> {
        jobs::lock(&self.files)
            .entry(id.into())
            .or_default()
            .clone()
    }
    /// Writes a running job's progress without holding the state: on a slow disk everybody who
    /// asks for the jobs, Play among them, would wait for it. One write of a job at a time;
    /// what comes meanwhile stays `unsaved` and goes with the next.
    pub(super) fn save_progress_apart(self: &Arc<Self>, state: &mut State, id: &str) {
        let (Some(run), Some(record)) = (state.runs.get_mut(id), state.records.get(id)) else {
            return;
        };
        run.unsaved = true;
        run.progress_saved = Some(tokio::time::Instant::now());
        if run.saving {
            return;
        }
        let bytes = match serde_json::to_vec(record) {
            Ok(bytes) => bytes,
            Err(_) => return,
        };
        (run.saving, run.unsaved) = (true, false);
        let (started, file) = (run.started, self.file(id));
        let turn = file.turn();
        let (shared, id) = (self.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || {
            let written = file.write(turn, || shared.write(&id, &bytes));
            // The job's next run, if there is one already, has its own.
            let mut state = jobs::lock(&shared.state);
            if let Some(run) = state.runs.get_mut(&id).filter(|r| r.started == started) {
                run.saving = false;
                run.unsaved |= written.is_err();
            }
            drop(state);
            if let Err(error) = written {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: could not record progress: {error:#}"),
                );
            }
        });
    }
    /// Deletes a record's file; one that is not there is fine.
    pub(super) fn remove_file(&self, id: &str) -> Result<()> {
        let file = self.file(id);
        let remove = || match std::fs::remove_file(self.path(id)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
        jobs::on_disk(|| file.write(file.turn(), remove)).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_write_never_replaces_a_newer_one() {
        let file = RecordFile::default();
        let (progress, phase) = (file.turn(), file.turn());
        assert!(file.write(phase, || Ok(())).unwrap());
        let late = file.write(progress, || panic!("the older one was written"));
        assert!(!late.unwrap());
        // A write that failed holds nothing back.
        let (first, second) = (file.turn(), file.turn());
        assert!(file.write(second, || anyhow::bail!("full disk")).is_err());
        assert!(file.write(first, || Ok(())).unwrap());
    }
}
