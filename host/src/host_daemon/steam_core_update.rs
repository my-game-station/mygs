//! Keeps the standalone Steam core on Valve's latest build: shortly after the host starts
//! and every 12 hours, never while a game runs or a host operation is active.
use super::Shared;
use mygs_store_steam::standalone::package::update::{self, Outcome};
use std::{sync::Arc, time::Duration};

pub(super) fn start(shared: &Arc<Shared>) {
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut wait = Duration::from_secs(5 * 60);
        loop {
            tokio::time::sleep(wait).await;
            let Some(shared) = weak.upgrade() else { return };
            let asked = weak.clone();
            drop(shared);
            let idle: update::Idle = Box::new(move || {
                let shared = asked.upgrade();
                Box::pin(async move {
                    match shared {
                        Some(shared) => super::stores::idle_for_sign_out(&shared, "Steam")
                            .await
                            .is_ok(),
                        None => false,
                    }
                })
            });
            let result = update::check(idle).await;
            wait = match result {
                Ok(Outcome::Deferred) => Duration::from_secs(30 * 60),
                Ok(outcome) => {
                    if !matches!(outcome, Outcome::NotSetUp | Outcome::Current) {
                        mygs_library::log::line("steam", &format!("core update: {outcome:?}"));
                    }
                    update::PERIOD
                }
                Err(error) => {
                    mygs_library::log::line("steam", &format!("core update failed: {error:#}"));
                    Duration::from_secs(60 * 60)
                }
            };
        }
    });
}
