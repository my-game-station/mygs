//! Background work after the compatibility tool changes (an update, a new default, a
//! per-game choice), each idle, ready environment is prepared for the tool its games now resolve
//! to, so the next launch starts at once. Launch prepares the rest (`prepare_for_launch`).
use super::*;
use std::collections::BTreeMap;

/// Environments prepared, and those whose preparation failed with why. An environment whose
/// games resolve to different tools is left to launch, which prepares it for the game started.
/// `root` is the compatibility settings root that `store` belongs to.
pub fn prepare_changed_environments(
    root: &Path,
    store: &EnvironmentStore,
    stopped: &dyn Fn() -> bool,
) -> Result<Vec<(String, Result<()>)>> {
    // Per environment: the tool its games want, or None when they disagree.
    let mut wanted: BTreeMap<String, Option<(String, Runner, CompatibilityConfig)>> =
        BTreeMap::new();
    for settings in all_game_settings(root)?.into_values() {
        let Some(id) = settings.environment_id.clone() else {
            continue;
        };
        // A game whose tool cannot be resolved (a removed pinned version) is left to its launch,
        // and keeps its environment out of the sweep rather than ending it.
        let target = (|| -> Result<Option<(String, Runner, CompatibilityConfig)>> {
            let config = settings.effective_runtime(root)?;
            let Some(runner) = config.resolve(&config.catalogue()?)? else {
                return Ok(None);
            };
            Ok(Some((
                RunnerBinding::from_runner(&runner)?.id,
                runner,
                config,
            )))
        })();
        match target {
            Ok(Some((binding, runner, config))) => {
                let entry = wanted
                    .entry(id)
                    .or_insert_with(|| Some((binding.clone(), runner, config)));
                if entry.as_ref().is_some_and(|(seen, ..)| *seen != binding) {
                    *entry = None;
                }
            }
            Ok(None) => {}
            Err(_) => {
                wanted.insert(id, None);
            }
        }
    }
    let mut done = vec![];
    for (id, target) in wanted {
        let Some((_, runner, config)) = target else {
            continue;
        };
        if stopped() {
            break;
        }
        if store.check_runner(&id, &runner).is_ok()
            || !store.preparable(&id, &runner).unwrap_or(false)
        {
            continue;
        }
        done.push((
            id.clone(),
            store.prepare_for_launch(&id, &runner, &config, stopped),
        ));
    }
    Ok(done)
}
