//! Built-in stores with a contract catalogue launch through the store contract:
//! `route_facts`, `readiness`, `recipe` and `prepare`. The recipe becomes the same `Game` an
//! extension's `launch.plan` gives, so the guardian, Follow the game, capture and the
//! not-started rule treat it as any other game. Steam and Epic keep their own paths.
use super::{Entry, HostLibrary};
use crate::host_daemon::store_registry::StoreRegistry;
use crate::resolver::{EPIC_STORE, STEAM_STORE};
use anyhow::{Context, Result};
use mss_session::{Game, ProcessVisibility};
use mygs_store_contract::{
    Capability, ErrorCategory, LaunchRecipe, LaunchRequest, StopSignal, Store, StoreError, StoreId,
    codes,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

impl HostLibrary {
    /// The host's stores: from then on, a registered store that declares launch plays its
    /// games through the contract.
    pub fn set_store_registry(&mut self, stores: Arc<StoreRegistry>) {
        self.store_registry = Some(stores);
    }

    /// The store that launches `source`'s games through the contract: registered, neither
    /// Steam nor Epic, and declaring `Capability::Launch`. No store is built here.
    pub(crate) fn contract_store(&self, source: &str) -> Option<(Arc<StoreRegistry>, StoreId)> {
        let stores = self.store_registry.as_ref()?;
        let id = stores.by_library_source(source)?;
        if matches!(id.as_str(), STEAM_STORE | EPIC_STORE) {
            return None;
        }
        let (_, capabilities) = stores.declared(id.as_str()).ok()?;
        capabilities
            .supports(Capability::Launch)
            .then(|| (stores.clone(), id))
    }
}

/// The typed refusal of a launch the store's route or readiness stops, with the host's
/// public wording where it has one.
fn refusal(code: &str, category: Option<ErrorCategory>, message: &str) -> anyhow::Error {
    crate::launch_resolver::launch_refusal(code)
        .unwrap_or_else(|| {
            let category = category
                .or_else(|| codes::category(code))
                .unwrap_or(ErrorCategory::Internal);
            StoreError::new(category, code, message)
        })
        .into()
}

/// The store's preferred route when it is available, else its first available one, checked
/// ready. A launch action names the route itself: a game menu's launch button launches the
/// route of the same id (Ubisoft's "Uninstall in Ubisoft Connect"); an action that is no
/// route is refused. Local reads only. A blocked route or a failed check is refused with its
/// code.
pub(crate) fn ready_request(
    store: &dyn Store,
    game: &str,
    action: Option<&str>,
) -> Result<LaunchRequest> {
    let facts = store.route_facts(game, &[])?;
    let available = |id: &str| facts.routes.iter().any(|r| r.id == id && r.available());
    if let Some(action) = action
        && !facts.routes.iter().any(|r| r.id == action)
    {
        return Err(refusal(
            codes::INVALID_LAUNCH_ACTION,
            None,
            "Unknown launch action",
        ));
    }
    let route = action
        .map(str::to_owned)
        .or_else(|| facts.preferred.clone())
        .filter(|id| available(id))
        .or_else(|| {
            facts
                .routes
                .iter()
                .find(|r| r.available())
                .map(|r| r.id.clone())
        });
    let Some(route) = route else {
        let blocker = facts.routes.iter().flat_map(|r| &r.blockers).next();
        return Err(match blocker {
            Some(b) => refusal(&b.code, Some(b.category), &b.message),
            None => refusal(codes::NOT_INSTALLED, None, "This game has no way to start"),
        });
    };
    let request = LaunchRequest {
        game: game.to_owned(),
        route,
        offline: false,
        runtime_retry: None,
    };
    let readiness = store.readiness(&request)?;
    if let Some(check) = readiness.checks.iter().find(|c| !c.passed) {
        return Err(refusal(&check.code, None, &check.message));
    }
    Ok(request)
}

/// The early check's blockers: empty when the game is ready. Never builds a recipe.
pub(crate) fn check_blockers(stores: &StoreRegistry, id: &StoreId, game: &str) -> Vec<String> {
    let checked = stores
        .get(id.as_str())
        .and_then(|store| ready_request(store.as_ref(), game, None));
    match checked {
        Ok(_) => Vec::new(),
        Err(error) => match error.downcast_ref::<StoreError>() {
            Some(refused) => vec![refused.code.clone()],
            None => {
                mygs_library::log::line("launch-check", &format!("{id} readiness: {error:#}"));
                vec!["installation_unavailable".into()]
            }
        },
    }
}

/// Stops a launch's `prepare` steps when the launch is dropped (stopped or cancelled: a
/// Steam or Epic resolve also stops by being dropped) or its preparation window runs out.
#[derive(Clone)]
pub(crate) struct PrepareStop {
    dropped: Arc<AtomicBool>,
    deadline: Instant,
}

impl PrepareStop {
    pub(crate) fn within(limit: Duration) -> Self {
        Self {
            dropped: Arc::default(),
            deadline: Instant::now() + limit,
        }
    }
    /// Held by the future that owns the work: dropping it stops the work.
    pub(crate) fn stop_on_drop(&self) -> StopOnDrop {
        StopOnDrop(self.dropped.clone())
    }
}

/// Sets its stop when dropped, with the future that owns it.
pub(crate) struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl StopSignal for PrepareStop {
    fn stopped(&self) -> bool {
        self.dropped.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }
}

/// The game's recipe on its ready route, after the recipe's `prepare` steps ran in order.
/// A step that `stop` ended refuses the launch as `cancelled`. Blocking: call it on the
/// blocking pool.
pub(crate) fn launch_recipe(
    stores: &StoreRegistry,
    id: &StoreId,
    game: &str,
    action: Option<&str>,
    stop: &PrepareStop,
) -> Result<LaunchRecipe> {
    let store = stores.get(id.as_str())?;
    let request = ready_request(store.as_ref(), game, action)?;
    let recipe = store.recipe(&request)?;
    mygs_library::log::stage("resolve", &resolve_line(id, &recipe));
    for step in &recipe.prepare {
        mygs_library::log::stage("prepare", &format!("store={id} step={}", step.label));
        let prepared = store.prepare(game, step, stop);
        if stop.stopped() {
            if let Err(error) = &prepared {
                mygs_library::log::line("launch", &format!("{id} prepare stopped: {error}"));
            }
            return Err(StoreError::new(
                ErrorCategory::Cancelled,
                codes::CANCELLED,
                "The game's preparation was stopped",
            )
            .into());
        }
        prepared?;
    }
    Ok(recipe)
}

/// What the log says of a recipe: never its arguments or environment values, which can
/// carry a store's secrets.
fn resolve_line(id: &StoreId, recipe: &LaunchRecipe) -> String {
    format!(
        "store={id} route={} arguments={} compatibility_tool={} prepare={}",
        recipe.route,
        recipe.arguments.len(),
        recipe.compatibility_tool.is_some(),
        recipe.prepare.len()
    )
}

/// The game's process from its store's recipe (`launch_recipe`, then `recipe_game`) on the
/// blocking pool, and whether MyGS runs it through Proton without the Steam client app.
/// Dropping the future stops a running `prepare` step, and so does `limit`.
pub(crate) async fn store_game(
    stores: Arc<StoreRegistry>,
    id: StoreId,
    entry: Entry,
    action: Option<String>,
    compat: Compat,
    limit: Duration,
) -> Result<(Game, bool)> {
    let stop = PrepareStop::within(limit);
    let _stop_on_drop = StopOnDrop(stop.dropped.clone());
    tokio::task::spawn_blocking(move || {
        let recipe = launch_recipe(
            &stores,
            &id,
            &entry.game.source_id,
            action.as_deref(),
            &stop,
        )?;
        recipe_game(&entry, recipe, &compat, &stop)
    })
    .await?
}

/// Where a recipe's compatibility tool and environment come from.
pub(crate) struct Compat {
    /// The compatibility settings root.
    pub(crate) config: PathBuf,
    pub(crate) environments: mygs_runners::EnvironmentStore,
}

/// The process the guardian starts from a recipe, and whether MyGS runs it through Proton
/// without the Steam client app. Secret arguments reach the game's argv
/// only, as Epic's exchange token does. A recipe that asks for a compatibility tool runs
/// through the tool and environment MyGS picks by its normal rules, as an extension plan's
/// `compat` does.
// shortcut: the recipe's progress_location and played_offline (progress and Cloud) and route
// evidence for route_facts are not used yet; wire them when GOG or Amazon need them.
/// An environment bound to an older tool is prepared for the current one first, until `stop`.
pub(crate) fn recipe_game(
    entry: &Entry,
    recipe: LaunchRecipe,
    compat: &Compat,
    stop: &PrepareStop,
) -> Result<(Game, bool)> {
    let mut game = Game {
        process_visibility: ProcessVisibility::Private,
        id: entry.game_id.clone(),
        name: entry.game.name.clone(),
        executable: recipe.executable,
        args: recipe.arguments.command_line(),
        cwd: recipe.working_directory,
        env: recipe.environment,
    };
    game.args
        .extend(mygs_runners::game_settings(&compat.config, &game.id)?.extra_args);
    let mut proton = false;
    if recipe.compatibility_tool.is_some() {
        // A store recipe's own prefix is not used: every game has its own setup.
        (game, proton) =
            super::launch::compat_game(game, &compat.config, &compat.environments, &|| {
                stop.stopped()
            })
            .context("compatibility tool for the store's game")?;
    }
    game.validate_session_environment()?;
    Ok((game, proton))
}

#[cfg(test)]
#[path = "store_launch_tests.rs"]
mod tests;
