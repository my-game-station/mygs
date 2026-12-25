//! Daemon-backed store and local pages. Store game keys come from the library snapshot.
use super::page::{PageOperation, finalize, item_unknown, one_line};
use super::page_standard::{self, StandardContext};
use super::{PageOf, PageWrite, Refusal, RunState, Viewer};
use crate::host_daemon::settings_control::{self, GameRef, PreparedWrite};
use crate::host_daemon::store_ops::{self, HostStores};
use crate::host_daemon::store_registry::StoreRegistry;
use crate::host_daemon::{Shared, blocking};
use mygs_library::settings_registry as registry;
use mygs_page::validate::{find, is_value};
use mygs_page::{Description, Item, Kind, Reach, Scope, SourceKind, SourceRef, ValueFrom};
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub(super) enum Target {
    Local(String),
    Store(StorePage),
}

pub(super) struct StorePage {
    stores: Arc<StoreRegistry>,
    source: SourceRef,
    game: Option<GameRef>,
    installed: bool,
    /// The runner's standard settings support, for a game's page.
    standard: Option<StandardContext>,
    /// `display.fps` changes during play (see `live_fps`).
    live_fps: bool,
}

impl Target {
    /// None leaves extension lookup (including disabled and missing games) to the adapter path.
    pub(super) async fn resolve(
        shared: &Arc<Shared>,
        of: PageOf<'_>,
    ) -> Result<Option<Self>, Refusal> {
        let game = match of {
            PageOf::Extension(_) => return Ok(None),
            PageOf::Store(_) => None,
            PageOf::Game(id) => {
                shared.library.ensure_loaded().await;
                let library = shared.library.0.lock().await;
                let Some(entry) = library
                    .entries
                    .iter()
                    .find(|e| e.game_id == id)
                    .filter(|e| e.extension().is_none() && !library.is_disabled_game(id))
                else {
                    return Ok(None);
                };
                if entry.game.source == "local" {
                    return Ok(Some(Self::Local(entry.game_id.clone())));
                }
                Some((
                    GameRef {
                        id: entry.game_id.clone(),
                        source: entry.game.source.clone(),
                        source_id: entry.game.source_id.clone(),
                    },
                    entry.game.installed,
                ))
            }
        };
        let stores = shared
            .stores
            .store_registry()
            .map_err(|e| store_failure("registry", e))?;
        let store = match of {
            PageOf::Store(id) => id.to_owned(),
            PageOf::Game(_) => stores
                .by_library_source(&game.as_ref().expect("game target").0.source)
                .ok_or_else(unknown_store)?
                .to_string(),
            PageOf::Extension(_) => unreachable!("extension targets return before store lookup"),
        };
        let (identity, _) = stores.declared(&store).map_err(|_| unknown_store())?;
        let (game, installed) =
            game.map_or((None, false), |(game, installed)| (Some(game), installed));
        Ok(Some(Self::Store(StorePage {
            stores,
            source: SourceRef {
                kind: SourceKind::Store,
                id: store,
                name: identity.name,
                roles: Vec::new(),
            },
            game,
            installed,
            standard: None,
            live_fps: false,
        })))
    }

    pub(super) async fn dispatch(
        self,
        shared: &Arc<Shared>,
        viewer: Viewer<'_>,
        operation: PageOperation<'_>,
        run: Option<&RunState>,
    ) -> Result<(Option<String>, Description), Refusal> {
        match self {
            Self::Local(id) => match operation {
                PageOperation::Get => {
                    let source = SourceRef {
                        kind: SourceKind::Local,
                        id: "local".into(),
                        name: "local".into(),
                        roles: Vec::new(),
                    };
                    let mut page = Description::default();
                    let context = standard_context(shared, &id, viewer, run).await;
                    page_standard::merge(&mut page, &context);
                    if live_fps(&context, &id, viewer, run) {
                        mark_live_fps(&mut page);
                    }
                    Ok((None, finalize(page, &source, Some(&id), viewer)))
                }
                _ => Err(item_unknown()),
            },
            Self::Store(mut target) => {
                if let Some(id) = target.game_id().map(str::to_owned) {
                    let context = standard_context(shared, &id, viewer, run).await;
                    target.live_fps = live_fps(&context, &id, viewer, run);
                    target.standard = Some(context);
                }
                match operation {
                    PageOperation::Get => Ok((None, target.served(shared, viewer).await?)),
                    PageOperation::Set(write) => {
                        Ok((None, target.set(shared, viewer, write).await?))
                    }
                    PageOperation::Run(item) => target.run(shared, viewer, item).await,
                }
            }
        }
    }
}

/// A store or local game streamed from Gamescope has no session producer, and the host changes
/// its frame rate itself (`game_follow.rs`).
// shortcut: the capture is the page's guess when no launch was observed, and the host refuses
// the change on any other capture; move into `page_standard::evaluated` with the frame rate rules.
fn live_fps(
    context: &StandardContext,
    game: &str,
    viewer: Viewer<'_>,
    run: Option<&RunState>,
) -> bool {
    viewer.paired
        && context.capture == mygs_runners::standard::Capture::Gamescope
        && run.is_some_and(|run| !run.local && run.game.as_deref() == Some(game))
}

fn mark_live_fps(page: &mut Description) {
    if let Some(row) = page.standard.get_mut("display.fps") {
        row.live = mygs_page::Restart::Live;
    }
}

/// The standard settings a store or local game's runner supports, for this viewer.
async fn standard_context(
    shared: &Arc<Shared>,
    game: &str,
    viewer: Viewer<'_>,
    run: Option<&RunState>,
) -> StandardContext {
    let library = shared.library.0.lock().await;
    let runner = library.page_runner(game);
    library.standard_context(Some(game), viewer, run, Some(runner))
}

impl StorePage {
    fn id(&self) -> &str {
        self.source.id.as_str()
    }

    pub(super) fn installed(&self) -> bool {
        self.installed
    }

    pub(super) fn library_source(&self) -> &str {
        self.game.as_ref().map_or("", |game| game.source.as_str())
    }

    fn game_id(&self) -> Option<&str> {
        self.game.as_ref().map(|game| game.id.as_str())
    }

    fn game_key(&self) -> Option<&str> {
        self.game.as_ref().map(|game| game.source_id.as_str())
    }

    pub(super) async fn describe(&self) -> Result<Description, Refusal> {
        let game = self.game_key().map(str::to_owned);
        let key = game.clone();
        let page =
            store_ops::with_store(self.stores.clone(), self.source.id.clone(), move |store| {
                store.extras(key.as_deref())
            })
            .await
            .map_err(|error| store_failure(self.id(), error))?;
        let (mut page, warnings) = mygs_store_contract::sanitize_extras(game.as_deref(), page)
            .map_err(|error| store_failure(self.id(), error))?;
        for warning in warnings {
            log(self.id(), &warning);
        }
        if super::page::gate_jobs(&mut page, false) {
            log(
                self.id(),
                "Job buttons and progress items are unsupported on store pages.",
            );
        }
        Ok(page)
    }

    async fn full(&self, shared: &Arc<Shared>, viewer: Viewer<'_>) -> Result<Description, Refusal> {
        let mut page = self.describe().await?;
        let roots = settings_control::roots(shared);
        let game = self.game.clone();
        let this_device = !viewer.paired;
        let downloads = settings_control::download_view(shared).await;
        let layers = blocking(move || {
            settings_control::read_layers(
                &roots,
                game.as_ref(),
                this_device,
                downloads.as_ref(),
                &Map::new(),
            )
        })
        .await;
        for section in &mut page.sections {
            section.items.retain_mut(|item| {
                if !is_value(&item.kind) {
                    return true;
                }
                let Some(def) = registry::find(&item.id) else {
                    item.value = item.default.clone();
                    item.from = Some(if self.game.is_some() {
                        ValueFrom::Game
                    } else {
                        ValueFrom::Machine
                    });
                    return true;
                };
                if def.kind == registry::Kind::Choice
                    && def.values.iter().any(|choice| !choice.value.is_string())
                {
                    log(
                        self.id(),
                        &format!("{}: registry choices must have string ids", item.id),
                    );
                    return false;
                }
                let choices = match &item.kind {
                    Kind::Choice { options, .. } => Some(options.clone()),
                    _ if def.kind == registry::Kind::Choice => return false,
                    _ => None,
                };
                let Some(mapped) =
                    mygs_store_contract::page::setting(&item.id, self.game.is_some(), choices)
                else {
                    return false;
                };
                item.kind = mapped.kind;
                item.scope = mapped.scope;
                item.default = mapped.default;
                let resolved = registry::resolve(def, &layers);
                item.value = resolved.value;
                item.from = Some(provenance(resolved.source));
                true
            });
        }
        page.sections.retain(|section| !section.items.is_empty());
        Ok(page)
    }

    fn finalize(&self, mut page: Description, viewer: Viewer<'_>) -> Description {
        if let Some(context) = &self.standard {
            page_standard::merge(&mut page, context);
        }
        if self.live_fps {
            mark_live_fps(&mut page);
        }
        if viewer.paired {
            // The paired form drops them, once the rows that depend on them are settled.
            let items = page.sections.iter_mut().flat_map(|s| &mut s.items);
            for item in items.filter(|i| i.scope == Some(Scope::Machine)) {
                item.reach = Some(Reach::Host);
            }
        }
        finalize(page, &self.source, self.game_id(), viewer)
    }

    async fn served(
        &self,
        shared: &Arc<Shared>,
        viewer: Viewer<'_>,
    ) -> Result<Description, Refusal> {
        Ok(self.finalize(self.full(shared, viewer).await?, viewer))
    }

    async fn action(&self, item: &str, input: Value) -> anyhow::Result<Value> {
        let game = self.game_key().map(str::to_owned);
        let item = item.to_owned();
        store_ops::with_store(self.stores.clone(), self.source.id.clone(), move |store| {
            store.extra_action(game.as_deref(), &item, input)
        })
        .await
    }

    async fn set(
        &self,
        shared: &Arc<Shared>,
        viewer: Viewer<'_>,
        write: PageWrite,
    ) -> Result<Description, Refusal> {
        let _guard = self
            .stores
            .lock_page(self.id())
            .await
            .map_err(|_| unknown_store())?;
        if let Some(id) = self.game_id() {
            let state = shared.clone();
            if blocking(move || state.run_state().game).await.as_deref() == Some(id) {
                return Err(Refusal::new(
                    409,
                    "game-running",
                    "The game is running; settings change after it closes.",
                ));
            }
        }
        let full = self.full(shared, viewer).await?;
        let current = self.finalize(full.clone(), viewer);
        if !current
            .sections
            .iter()
            .any(|section| section.id == write.section && section.revision == write.revision)
        {
            return Err(Refusal::new(
                409,
                "page-stale",
                "The page section changed since it was read; read it again.",
            ));
        }
        let mut writes = Vec::with_capacity(write.values.len());
        for (key, value) in write.values {
            let (_, item) = find(&full, &key)
                .filter(|(section, item)| section.id == write.section && is_value(&item.kind))
                .ok_or_else(item_unknown)?;
            writes.push(preflight(item, value, viewer, self.game.as_ref())?);
        }
        for write in writes {
            let result = match write {
                Mutation::Registry(scope, write) => {
                    let game = self.game.clone().filter(|_| scope.per_game());
                    let reply = write
                        .apply(shared, game.as_ref().map(|g| g.id.as_str()), game.clone())
                        .await;
                    if reply["ok"] == true {
                        Ok(())
                    } else {
                        Err(action_failed())
                    }
                }
                Mutation::Store(item, value) => self
                    .action(&item, json!({"value": value}))
                    .await
                    .map(|_| ())
                    .map_err(|error| self.action_failure(error)),
            };
            if let Err(refusal) = result {
                let _ = self.served(shared, viewer).await;
                return Err(refusal);
            }
        }
        self.served(shared, viewer).await
    }

    async fn run(
        &self,
        shared: &Arc<Shared>,
        viewer: Viewer<'_>,
        item: &str,
    ) -> Result<(Option<String>, Description), Refusal> {
        let _guard = self
            .stores
            .lock_page(self.id())
            .await
            .map_err(|_| unknown_store())?;
        let full = self.describe().await?;
        let (_, button) = find(&full, item).ok_or_else(item_unknown)?;
        let Kind::Button { launch, job, .. } = button.kind else {
            return Err(item_unknown());
        };
        if viewer.paired && (!button.remote || self.game.is_none() || item == "store.import") {
            return Err(owner_only());
        }
        if launch || job {
            return Err(item_unknown());
        }
        if let Some(reason) = &button.disabled_reason {
            return Err(Refusal::new(409, "action-failed", reason));
        }
        let action = if item == "store.import" {
            let game = self.game_key().ok_or_else(item_unknown)?;
            store_ops::dispatch(
                &Arc::new(HostStores(shared.clone())),
                item,
                &json!({"store": self.id(), "game": game}),
            )
            .await
        } else {
            self.action(item, json!({})).await
        };
        let served = self.served(shared, viewer).await;
        let result = action.map_err(|error| self.action_failure(error))?;
        let message = result["message"]
            .as_str()
            .map(one_line)
            .filter(|line| !line.trim().is_empty());
        Ok((message, served?))
    }

    fn action_failure(&self, error: anyhow::Error) -> Refusal {
        log(self.id(), &format!("{error:#}"));
        action_failed()
    }
}

enum Mutation {
    Registry(registry::Scope, PreparedWrite),
    Store(String, Value),
}

fn preflight(
    item: &Item,
    value: Value,
    viewer: Viewer<'_>,
    game: Option<&GameRef>,
) -> Result<Mutation, Refusal> {
    let scope = item.scope.ok_or_else(item_unknown)?;
    if viewer.paired && crate::live_settings::owner_only(item, &value) {
        return Err(owner_only());
    }
    if viewer.client.is_empty() && matches!(scope, Scope::Device | Scope::GameOnDevice) {
        return Err(item_unknown());
    }
    let invalid = || {
        Refusal::new(
            400,
            "value-invalid",
            format!("Invalid value for {}.", item.id),
        )
    };
    let value = if value.is_null() {
        value
    } else if matches!(item.kind, Kind::Choice { .. }) {
        // Store choice ids are strings from the current description.
        mygs_page::value::holds(item, &value)
            .then_some(value)
            .ok_or_else(invalid)?
    } else {
        mygs_page::value::coerce(item, &value).ok_or_else(invalid)?
    };
    if registry::find(&item.id).is_none() {
        return Ok(Mutation::Store(item.id.clone(), value));
    }
    let scope = match scope {
        Scope::GameOnDevice => registry::Scope::GameOnDevice,
        Scope::Device => registry::Scope::Device,
        Scope::Game => registry::Scope::Game,
        Scope::Machine => registry::Scope::Host,
    };
    let target = game.filter(|_| scope.per_game());
    let write = settings_control::prepare_write(&item.id, scope, target.is_some(), &value)
        .map_err(|_| invalid())?;
    write
        .check_device(!viewer.paired)
        .map_err(|_| owner_only())?;
    write.check_target(target).map_err(|_| invalid())?;
    Ok(Mutation::Registry(scope, write))
}

fn provenance(source: registry::Source) -> ValueFrom {
    match source {
        registry::Source::GameOnDevice => ValueFrom::GameOnDevice,
        registry::Source::Device => ValueFrom::Device,
        registry::Source::Game => ValueFrom::Game,
        registry::Source::Host => ValueFrom::Machine,
        registry::Source::Default => ValueFrom::Default,
    }
}

pub(super) fn owner_only() -> Refusal {
    Refusal::new(403, "owner-only", "Only the host's owner can change this.")
}

fn unknown_store() -> Refusal {
    Refusal::new(
        404,
        "not-found",
        "This store is not available on this host.",
    )
}

fn action_failed() -> Refusal {
    Refusal::new(
        409,
        "action-failed",
        "The store could not complete this action.",
    )
}

fn store_failure(id: &str, error: anyhow::Error) -> Refusal {
    log(id, &format!("{error:#}"));
    Refusal::new(
        503,
        "store-failed",
        "The store page is unavailable. Try again.",
    )
}

fn log(id: &str, message: &str) {
    mygs_library::log::line(
        "store-page",
        &format!("{id}: {}", mygs_library::log::redact(message)),
    );
}

#[cfg(test)]
mod live_fps_tests {
    use super::*;
    use mygs_runners::standard::Capture;

    #[test]
    fn frame_rate_is_live_only_for_the_streamed_gamescope_game() {
        let context = |capture| StandardContext {
            play: page_standard::Play::Stream,
            capture,
            runner: None,
        };
        let viewer = |paired| Viewer {
            client: "device",
            paired,
        };
        let run = |game: &str, local| RunState {
            game: Some(game.into()),
            local,
            ..Default::default()
        };
        let streamed = run("game", false);
        let gamescope = context(Capture::Gamescope);
        assert!(live_fps(&gamescope, "game", viewer(true), Some(&streamed)));
        assert!(!live_fps(&gamescope, "game", viewer(true), None));
        assert!(!live_fps(
            &gamescope,
            "other",
            viewer(true),
            Some(&streamed)
        ));
        assert!(!live_fps(
            &gamescope,
            "game",
            viewer(false),
            Some(&streamed)
        ));
        assert!(!live_fps(
            &gamescope,
            "game",
            viewer(true),
            Some(&run("game", true))
        ));
        assert!(!live_fps(
            &context(Capture::None),
            "game",
            viewer(true),
            Some(&streamed)
        ));

        let mut page = Description::default();
        page_standard::merge(&mut page, &gamescope);
        mark_live_fps(&mut page);
        assert_eq!(page.standard["display.fps"].live, mygs_page::Restart::Live);
        assert_eq!(
            page.standard["display.resolution"].live,
            mygs_page::Restart::NextLaunch
        );
    }

    #[test]
    fn a_paired_device_cannot_write_an_owners_store_item() {
        let own =
            json!({"id": "x", "label": "X", "scope": "game", "kind": "switch", "reach": "host"});
        let mode = json!({"id": "x", "label": "X", "scope": "game", "kind": "choice", "options": [
            {"value": "a", "label": "A"}, {"value": "b", "label": "B", "reach": "host"}]});
        let write = |item: &Value, value: Value, paired| {
            let item: Item = serde_json::from_value(item.clone()).unwrap();
            preflight(
                &item,
                value,
                super::Viewer {
                    client: "client",
                    paired,
                },
                None,
            )
            .err()
            .map(|e| e.code)
        };
        assert_eq!(write(&own, json!(true), true), Some("owner-only"));
        assert_eq!(write(&mode, json!("b"), true), Some("owner-only"));
        assert_eq!(write(&mode, json!("a"), true), None);
        assert_eq!(write(&mode, Value::Null, true), Some("owner-only"));
        assert_eq!(write(&mode, Value::Null, false), None);
        let mut held = mode.clone();
        held["value"] = json!("b");
        assert_eq!(write(&held, json!("a"), true), Some("owner-only"));
        assert_eq!(write(&own, json!(true), false), None);
        assert_eq!(write(&mode, json!("b"), false), None);
    }
}
