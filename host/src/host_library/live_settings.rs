//! Resolve in-play changes against the same standard support and stores as launch.
use super::page::{Layers, PageOf, Viewer, layers, resolve_values};
use super::page_standard::{self, Play, StandardContext};
use super::{InProcessLibrary, Refusal};
use crate::live_settings::{
    Destination, Layer, LiveCapture, LiveContext, LiveFailure, LiveResult, PreparedLive, owner_only,
};
use mygs_library::settings_registry::{self as registry, Scope};
use mygs_page::standard::{Applier, KEYS};
use mygs_page::validate::{find, is_value};
use mygs_page::{Description, Restart};
use mygs_runners::standard::Capture;
use mygs_store_contract::codes;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

fn standard_context(capture: LiveCapture) -> StandardContext {
    let capture = match capture {
        LiveCapture::None => Capture::None,
        LiveCapture::Gamescope => Capture::Gamescope,
    };
    StandardContext {
        play: if capture == Capture::None {
            Play::Local
        } else {
            Play::Stream
        },
        capture,
        runner: None,
    }
}

pub(crate) fn decorate_live_page(page: &mut Description, producer_version: Option<u32>) {
    for (key, row) in &mut page.standard {
        if producer_version != Some(2) || key == "display.hdr" || row.applier != Applier::Source {
            row.live = Restart::NextLaunch;
        }
    }
    if producer_version != Some(2) {
        for item in page
            .sections
            .iter_mut()
            .flat_map(|section| &mut section.items)
        {
            if item.restart == Some(Restart::Live) {
                item.restart = Some(Restart::NextLaunch);
            }
        }
    }
}

fn source_refusal() -> LiveFailure {
    LiveFailure::refused(Layer::Source)
}

pub(crate) fn prepare_live_page(
    page: &Description,
    context: LiveContext,
    paired: bool,
    mut values: Map<String, Value>,
) -> Result<PreparedLive, LiveFailure> {
    if !(1..=128).contains(&values.len()) {
        return Err(LiveFailure::new(codes::VALUE_INVALID, None));
    }
    // Check the full form first, including items hidden from paired viewers.
    if paired
        && values
            .iter()
            .any(|(key, value)| find(page, key).is_some_and(|(_, item)| owner_only(item, value)))
    {
        return Err(LiveFailure::new(codes::OWNER_ONLY, None));
    }

    let standard = standard_context(context.capture);
    let support = page_standard::evaluated(page, &standard);
    let mut in_play = page.clone();
    in_play.standard = support;
    decorate_live_page(&mut in_play, context.producer_version);

    let mut destinations = BTreeMap::new();
    let mut requested = Map::new();
    for (key, value) in &values {
        if !KEYS.contains(&key.as_str()) {
            let (_, item) = find(&in_play, key)
                .filter(|(_, item)| is_value(&item.kind) && item.restart == Some(Restart::Live))
                .ok_or_else(source_refusal)?;
            destinations.insert(key.clone(), Destination::Item(Box::new(item.clone())));
            continue;
        }

        let row = in_play.standard.get(key).ok_or_else(source_refusal)?;
        let blocked_by_capture = context.producer_version == Some(2)
            && context.capture == LiveCapture::Gamescope
            && matches!(key.as_str(), "display.resolution" | "display.fps")
            && page
                .standard
                .get(key)
                .is_some_and(|row| row.live == Restart::Live);
        if row.applier != Applier::Source || (row.live != Restart::Live && !blocked_by_capture) {
            return Err(source_refusal());
        }

        let def = registry::find(key).expect("standard keys are registry definitions");
        // A live edit is a per-game override. Display overrides on a paired receiver
        // are stored by that receiver, and this host owns the local game's Display rows.
        let scope = registry::ORDER
            .into_iter()
            .find(|scope| scope.per_game() && def.stored_at(*scope))
            .ok_or_else(source_refusal)?;
        let (_, mut checked) = registry::check_write(key, scope, true, value)
            .map_err(|error| LiveFailure::new(error.code(), None))?;
        if checked.is_null() {
            return Err(LiveFailure::new(codes::VALUE_INVALID, None));
        }
        if key == "display.resolution" && checked == "current" {
            let (width, height) = context
                .display
                .unwrap_or((context.current.width, context.current.height));
            checked = json!(format!("{width}x{height}"));
        }
        let mut layers = registry::Layers::default();
        layers.get_mut(scope).insert(key.clone(), checked);
        requested.insert(key.clone(), registry::resolve(def, &layers).value);
        destinations.insert(
            key.clone(),
            Destination::Standard {
                scope: (!(paired && scope == Scope::GameOnDevice)).then_some(scope),
            },
        );
    }

    let (canonical, _) = page_standard::effective(page, &requested, &standard);
    for key in requested.keys() {
        values.insert(
            key.clone(),
            canonical.get(key).cloned().ok_or_else(source_refusal)?,
        );
    }
    PreparedLive::new(context, values, destinations, paired)
}

impl InProcessLibrary {
    pub async fn prepare_live(
        &self,
        game: &str,
        viewer: Viewer<'_>,
        clients: &Path,
        context: &LiveContext,
        values: Map<String, Value>,
    ) -> Result<PreparedLive, LiveFailure> {
        let target = self
            .target(PageOf::Game(game))
            .await
            .map_err(|_| source_refusal())?;
        let mut page = self
            .source_page(&target)
            .await
            .map_err(|error| LiveFailure::new(error.code, None))?;
        // The paired check needs what its own items hold now; nothing else waits for that read.
        if viewer.paired && values.keys().any(|key| !KEYS.contains(&key.as_str())) {
            let stored = layers(&target, viewer, clients)
                .await
                .map_err(|error| LiveFailure::new(error.code, None))?;
            resolve_values(&mut page, &stored, &target.ext);
        }
        if let Ok(extension) = self.target(PageOf::Extension(&target.ext)).await {
            match self.source_page(&extension).await {
                Ok(defaults) => {
                    page.standard = mygs_page::standard::merge(&defaults.standard, &page.standard);
                }
                Err(error) => mygs_library::log::line(
                    "live-settings",
                    &format!("extension standard defaults unavailable: {}", error.code),
                ),
            }
        }
        prepare_live_page(&page, *context, viewer.paired, values)
    }

    /// The persistence half of a confirmed transaction. Check again after the
    /// extension write lock, so a session ending while queued cannot write.
    pub async fn save_live_items(
        &self,
        game: &str,
        viewer: Viewer<'_>,
        clients: &Path,
        plan: &PreparedLive,
        result: &LiveResult,
        current: impl Fn() -> bool + Send,
    ) -> Result<(), Refusal> {
        if result.values.is_empty() {
            return Ok(());
        }
        let mut writes = Layers::default();
        for (key, value) in &result.values {
            let Some(Destination::Item(item)) = plan.destinations().get(key) else {
                return Err(Refusal::new(400, codes::VALUE_INVALID, "Unprepared item."));
            };
            let scope = item
                .scope
                .filter(|_| {
                    mygs_page::value::holds(item, value) && !result.refused.contains_key(key)
                })
                .ok_or_else(|| Refusal::new(400, codes::VALUE_INVALID, "Invalid applied item."))?;
            writes.of_mut(scope).insert(key.clone(), value.clone());
        }
        let target = self.target(PageOf::Game(game)).await?;
        let _write = target.write.lock().await;
        if !current() {
            return Err(Refusal::new(409, codes::NOT_PLAYING, "The session ended."));
        }
        self.store_layers(&target, viewer, clients, writes).await
    }
}
