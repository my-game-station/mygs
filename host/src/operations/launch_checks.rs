//! Early launch checks: `launch.check {gameId}` when a game page opens and
//! `launch.check.discard {gameId}` when it is left. Local reads only, cached per game.
//! The check itself stays local. The host also asks the game's store to get it
//! ready in the background (`operations::readiness`); the reply never waits for that.
use crate::host_library::LaunchCheck;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const FRESH_FOR: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Cache(Mutex<HashMap<String, (Instant, LaunchCheck)>>);

impl Cache {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Instant, LaunchCheck)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// A check younger than `FRESH_FOR`.
    pub fn fresh(&self, game: &str) -> Option<LaunchCheck> {
        let mut checks = self.lock();
        checks.retain(|_, (at, _)| at.elapsed() < FRESH_FOR);
        checks.get(game).map(|(_, check)| check.clone())
    }
    pub fn store(&self, game: &str, check: LaunchCheck) {
        self.lock().insert(game.into(), (Instant::now(), check));
    }
    pub fn discard(&self, game: &str) {
        self.lock().remove(game);
    }
}

pub fn reply(check: &LaunchCheck) -> Value {
    json!({
        "ready": check.route.is_some() && !check.update,
        "route": check.route,
        "stages": check.plan.map(crate::launch_progress::stages).unwrap_or_default(),
        "blockers": check.blockers,
        "update": check.update,
        "setup": check.setup,
        "first_setup": check.first_setup,
    })
}

pub fn valid_game(game: &str) -> bool {
    !game.is_empty() && game.len() <= 128 && game.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_library::route_check;
    use mygs_store_steam::policy::{Blocker, LaunchRequirement, Route};

    #[test]
    fn the_reply_names_route_stages_and_blockers() {
        let standalone = reply(&route_check(Ok(Route::Standalone), false));
        assert_eq!(
            standalone,
            json!({"ready":true,"route":"standalone","stages":["checking","starting_steam",
                "signing_in","syncing_saves","starting_game","playing"],"blockers":[],"update":false,
                "setup":null,"first_setup":false})
        );
        // Closing an idle Steam app first is still the standalone route.
        assert_eq!(
            reply(&route_check(Ok(Route::StandaloneClosingSteam), true)),
            standalone
        );
        let tool = reply(&route_check(
            Ok(Route::SteamClient(Blocker::SteamToolMissing)),
            true,
        ));
        assert_eq!(tool["route"], "steam_client");
        assert_eq!(tool["blockers"], json!(["steam_tool_missing"]));
        assert_eq!(
            tool["stages"],
            json!(["checking", "starting_game", "playing"])
        );
        let rejected = reply(&route_check(
            Ok(Route::SteamClient(Blocker::NoSession)),
            false,
        ));
        assert_eq!(
            rejected["blockers"],
            json!(["steam_session_rejected_or_missing"])
        );
        let sign_in = reply(&route_check(Err(LaunchRequirement::SignIn), false));
        assert_eq!(sign_in["ready"], false);
        assert_eq!(sign_in["blockers"], json!(["steam-signin-required"]));
        let mut update = route_check(Ok(Route::Standalone), false);
        update.update = true;
        assert_eq!(reply(&update)["ready"], false);
        // The Steam app applies its pending update when it starts the game.
        let client = reply(&route_check(
            Ok(Route::SteamClient(Blocker::UpdatePending)),
            false,
        ));
        assert_eq!(
            (&client["ready"], &client["blockers"], &client["update"]),
            (&json!(true), &json!(["update_pending"]), &json!(false))
        );
        let mut first = route_check(Ok(Route::Standalone), false);
        first.first_setup = true;
        assert_eq!(reply(&first)["first_setup"], true);
        let refused = reply(&route_check(Err(LaunchRequirement::UpdateRequired), false));
        assert_eq!(
            (&refused["ready"], &refused["blockers"], &refused["update"]),
            (
                &json!(false),
                &json!(["steam-update-required"]),
                &json!(true)
            )
        );
    }

    #[test]
    fn checks_stay_fresh_for_a_minute_and_leaving_the_page_discards_them() {
        let cache = Cache::default();
        cache.store("a", route_check(Ok(Route::Standalone), false));
        assert!(cache.fresh("a").is_some());
        cache.lock().get_mut("a").unwrap().0 = Instant::now() - FRESH_FOR;
        assert!(cache.fresh("a").is_none());
        cache.store("a", route_check(Ok(Route::Standalone), false));
        cache.discard("a");
        assert!(cache.fresh("a").is_none());
        assert!(valid_game(&"ab".repeat(32)) && !valid_game("../x"));
    }
}
