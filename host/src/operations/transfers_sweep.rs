//! Storage cleanup rule R1: partial game downloads. A store lists the partial data of
//! every game without an unfinished job; data that was not written for 14 days, and whose
//! failed or cancelled job (when it still has one) ended 14 days ago, is discarded by the
//! store. The record stays as history, marked as holding no data.
use super::*;
use mygs_library::sweep::{Stop, Swept};
use mygs_store_contract::{PartialData, Store, StoreResult};
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

/// Partial data is kept this long after its last write and after its job ended.
pub const PARTIAL_DATA_EXPIRY: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// The game as its store names it: job records carry it with the store's prefix.
fn store_game<'a>(store: &str, record: &'a JobRecord) -> Option<&'a str> {
    let game = record.game_id.as_deref()?;
    Some(
        game.strip_prefix(store)
            .and_then(|rest| rest.strip_prefix(':'))
            .unwrap_or(game),
    )
}

type List<'a> = dyn Fn(&BTreeSet<String>) -> StoreResult<Vec<PartialData>> + 'a;
type Discard<'a> = dyn Fn(&str, &dyn Stop) -> StoreResult<Swept> + 'a;

impl Registry {
    /// One pass of the rule over `stores` (id and store). Blocking, for the sweep thread:
    /// the registry lock is held only to read and to mark records, never while a store
    /// lists or deletes. `dry` removes nothing and reports the same items.
    pub fn sweep_partial_data(
        &self,
        stores: &[(String, Arc<dyn Store>)],
        now: SystemTime,
        dry: bool,
        stop: &dyn Stop,
    ) -> Swept {
        let mut swept = Swept::default();
        for (id, store) in stores {
            if swept.stopped || stop.stop() {
                swept.stopped = true;
                break;
            }
            swept.add(&self.sweep_store(
                id,
                &|busy| store.partial_data(busy),
                &|game, stop| store.discard_partial_data(game, stop),
                now,
                dry,
                stop,
            ));
        }
        swept
    }

    fn sweep_store(
        &self,
        store: &str,
        list: &List<'_>,
        discard: &Discard<'_>,
        now: SystemTime,
        dry: bool,
        stop: &dyn Stop,
    ) -> Swept {
        let mut swept = Swept::default();
        let listed = match list(&self.busy_games(store)) {
            Ok(listed) => listed,
            Err(error) => {
                mygs_library::log::line(
                    "storage",
                    &format!(
                        "partial-download store={store} not listed: {} {}",
                        error.code, error.message
                    ),
                );
                swept.failed = 1;
                return swept;
            }
        };
        let seconds = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let ended_before = seconds.saturating_sub(PARTIAL_DATA_EXPIRY.as_secs());
        for entry in &listed {
            if stop.stop() {
                swept.stopped = true;
                return swept;
            }
            let quiet = now
                .duration_since(entry.written)
                .is_ok_and(|age| age >= PARTIAL_DATA_EXPIRY);
            if !quiet || self.ended_after(store, &entry.game, ended_before) {
                continue;
            }
            if dry {
                mygs_library::log::line(
                    "storage",
                    &format!(
                        "partial-download would remove store={store} game={} bytes={}",
                        entry.game, entry.bytes
                    ),
                );
                swept.removed += 1;
                swept.bytes += entry.bytes;
                continue;
            }
            // A job queued since the listing owns the data again.
            if self.busy_games(store).contains(&entry.game) {
                continue;
            }
            match discard(&entry.game, stop) {
                Ok(result) => {
                    mygs_library::log::line(
                        "storage",
                        &format!(
                            "partial-download store={store} game={} bytes={} failed={} stopped={}",
                            entry.game, result.bytes, result.failed, result.stopped
                        ),
                    );
                    swept.removed += u32::from(result.removed > 0);
                    swept.bytes += result.bytes;
                    swept.failed += result.failed;
                    if result.stopped {
                        swept.stopped = true;
                        return swept;
                    }
                    if result.failed == 0 {
                        self.mark_without_data(store, Some(&entry.game), ended_before, &[]);
                    }
                }
                Err(error) => {
                    mygs_library::log::line(
                        "storage",
                        &format!(
                            "partial-download store={store} game={} kept: {} {}",
                            entry.game, error.code, error.message
                        ),
                    );
                    swept.failed += 1;
                }
            }
        }
        if !dry {
            // Old records whose data is already gone: the store lists nothing for them.
            let with_data = listed.iter().map(|e| e.game.as_str()).collect::<Vec<_>>();
            self.mark_without_data(store, None, ended_before, &with_data);
        }
        swept
    }

    /// The games of `store` with an unfinished job or a cleanup in progress.
    fn busy_games(&self, store: &str) -> BTreeSet<String> {
        let state = jobs::lock(&self.0.state);
        state
            .records
            .values()
            .filter(|r| r.store == store && state.reserved(r))
            .filter_map(|r| store_game(store, r).map(str::to_owned))
            .collect()
    }

    /// Whether a job of the game that still holds data ended after `ended_before`: the
    /// owner may still retry it.
    fn ended_after(&self, store: &str, game: &str, ended_before: u64) -> bool {
        jobs::lock(&self.0.state).records.values().any(|r| {
            r.store == store
                && store_game(store, r) == Some(game)
                && holds_partial_download(r)
                && r.updated > ended_before
        })
    }

    /// Records the data of old finished jobs as gone: of `game`, or of every game of the
    /// store that is neither busy nor in `with_data`.
    fn mark_without_data(
        &self,
        store: &str,
        game: Option<&str>,
        ended_before: u64,
        with_data: &[&str],
    ) {
        let state = jobs::lock(&self.0.state);
        let ids = state
            .records
            .values()
            .filter(|r| r.store == store && holds_partial_download(r) && r.updated <= ended_before)
            .filter(|r| {
                store_game(store, r).is_some_and(|found| match game {
                    Some(game) => found == game,
                    None => {
                        !with_data.contains(&found)
                            && !state.records.values().any(|other| {
                                other.store == store
                                    && state.reserved(other)
                                    && store_game(store, other) == Some(found)
                            })
                    }
                })
            })
            .filter(|r| r.payload.is_object())
            .map(|r| r.id.clone())
            .collect::<Vec<_>>();
        drop(state);
        for id in ids {
            // One record per hold: each write is saved to disk under the lock, and a launch
            // or a job list must not wait for all of them behind this low-priority thread.
            let mut state = jobs::lock(&self.0.state);
            // Dropped by the cap or changed since the list was made.
            let still = state
                .records
                .get(&id)
                .is_some_and(|r| holds_partial_download(r) && r.updated <= ended_before);
            if !still {
                continue;
            }
            let marked = self.0.update(&mut state, &id, |r| {
                if let Some(payload) = r.payload.as_object_mut() {
                    payload.insert("keep_data".into(), false.into());
                }
            });
            if let Err(error) = marked {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: could not record expired data: {error:#}"),
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "transfers_sweep_tests.rs"]
mod tests;
