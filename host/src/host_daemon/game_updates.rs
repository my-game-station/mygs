//! Game updates decided by MyGS. An extension only reports versions
//! (`updates.check`) and runs the job MyGS starts. Every 6 hours, and only while no game owns
//! the host, MyGS checks each installed extension game that has channels:
//! - a newer version with automatic updates on (the game's own value, else the host's) and no
//!   pin is queued as an automatic job, which waits while a game runs or streams;
//! - otherwise the game is marked `update_available` in the library for the owner.
//!
//! The owner's `game.update` queues the same job as the owner's request: it runs at once.
use super::Shared;
use super::extension_updates::{CheckTiming, playing};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// First check 5 minutes after start, then every 6 hours per game; 10 minutes between tries
/// while a game owns the host.
pub fn timing() -> CheckTiming {
    CheckTiming {
        first: Duration::from_secs(5 * 60),
        every: Duration::from_secs(6 * 60 * 60),
        retry: Duration::from_secs(10 * 60),
    }
}

/// The game's own value wins over the host's.
pub(crate) fn effective_automatic(host: bool, game: Option<bool>) -> bool {
    game.unwrap_or(host)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Queue an automatic update.
    Queue,
    /// Only show the owner that an update is available.
    Mark,
}

/// What a found newer version leads to: a pinned game is never updated automatically.
pub(crate) fn decide(automatic: bool, pinned: bool) -> Next {
    if automatic && !pinned {
        Next::Queue
    } else {
        Next::Mark
    }
}

pub async fn run(shared: Arc<Shared>) {
    let timing = shared.options.installer.game_checks.clone();
    tokio::time::sleep(timing.first).await;
    let mut checked: HashMap<String, Instant> = HashMap::new();
    loop {
        shared.library.ensure_loaded().await;
        let games = shared.library.0.lock().await.update_candidates();
        for game in games {
            if checked
                .get(&game)
                .is_some_and(|at| at.elapsed() < timing.every)
            {
                continue;
            }
            if playing(&shared).await {
                break;
            }
            check_one(&shared, &game).await;
            checked.insert(game, Instant::now());
        }
        tokio::time::sleep(timing.retry).await;
    }
}

async fn check_one(shared: &Arc<Shared>, game: &str) {
    let log = |what: &str| mygs_library::log::line("updates", &format!("game {game}: {what}"));
    let check = match shared.library.check_update(game).await {
        Ok(check) => check,
        Err(refusal) => return log(&format!("check failed: {}", refusal.code)),
    };
    let mark = match &check.available {
        Some(version) => {
            let host = shared
                .stores
                .download_scheduler()
                .is_ok_and(|scheduler| scheduler.settings().automatic_updates);
            let automatic = effective_automatic(host, check.automatic);
            match decide(automatic, check.pinned.is_some()) {
                Next::Queue => {
                    match super::extension_jobs::start_update(shared, game, true).await {
                        Ok(job) => log(&format!("automatic update {} queued", job.id)),
                        // Already queued (or refused): the owner still sees it on the game.
                        Err(refusal) => log(&format!("update not queued: {}", refusal.code)),
                    }
                    Some(version.clone())
                }
                Next::Mark => Some(version.clone()),
            }
        }
        None => None,
    };
    if shared.library.0.lock().await.mark_update(game, mark) {
        shared.library.reload_because("game-update").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_override_beats_the_host_setting() {
        assert!(effective_automatic(true, None));
        assert!(!effective_automatic(false, None));
        assert!(!effective_automatic(true, Some(false)));
        assert!(effective_automatic(false, Some(true)));
    }

    #[test]
    fn an_available_update_is_queued_automatically_only_when_allowed() {
        assert_eq!(decide(true, false), Next::Queue);
        assert_eq!(decide(false, false), Next::Mark);
    }

    #[test]
    fn a_pinned_game_is_never_updated_automatically() {
        assert_eq!(decide(true, true), Next::Mark);
        assert_eq!(decide(false, true), Next::Mark);
    }
}
