//! The question of a game whose own compatibility tool version is not installed:
//! use the default, download that version, or leave it. Asked when a launch is refused for it,
//! of whoever pressed Play. The facts name versions, never paths.
use super::asks::{AskRefusal, Finish, NewRecord, Subject};
use super::{Shared, ask_control, blocking};
use crate::host_library::missing_pin;
use anyhow::{Context, Result, bail};
use mygs_page::question::{self, Question};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

/// After a day it closes as Cancel; the next Play asks again.
const LASTS: u64 = 24 * 60 * 60 * 1000;

/// What a missing version leaves to choose from. Names only.
struct Facts {
    /// The version as the owner knows it, and as its release is tagged.
    missing: String,
    tag: String,
    /// What the game can use instead.
    default: Option<String>,
    /// The tool family that has a release to download.
    kind: Option<String>,
}

fn facts(
    pin: &mygs_runners::CompatibilityConfig,
    default: Option<&mygs_runners::Runner>,
    steam: bool,
) -> Facts {
    let tag = tag_of(pin);
    let family = mygs_runners::family_by_id(&pin.family);
    Facts {
        missing: mygs_runners::display_name(&tag),
        // A Windows game from Steam runs with Proton only, never with a Wine default.
        default: default
            .filter(|runner| !steam || runner.kind == mygs_runners::RunnerKind::Proton)
            .map(|runner| mygs_runners::display_name(&runner.version)),
        kind: family
            .filter(|family| tag.starts_with(&family.tag_prefix))
            .map(|family| family.kind.clone()),
        tag,
    }
}

fn fit(text: String) -> String {
    text.chars().take(64).collect()
}

/// `None` when only Cancel would be left: there is nothing to decide.
fn question(facts: &Facts) -> Result<Option<Question>> {
    let (missing, default) = (&facts.missing, facts.default.as_deref());
    let mut choices = vec![];
    if let Some(default) = default {
        choices.push(json!({
            "id": "default", "role": "safe", "default": true,
            "label": fit(format!("Use default ({default})")),
            "translations": {"ar": {"label": fit(format!("استخدام الافتراضي ({default})"))}},
        }));
    }
    if facts.kind.is_some() {
        choices.push(json!({
            "id": "download", "starts_job": true,
            "label": fit(format!("Download {missing}")),
            "translations": {"ar": {"label": fit(format!("تنزيل {missing}"))}},
        }));
    }
    if choices.is_empty() {
        return Ok(None);
    }
    choices.push(json!({
        "id": "cancel", "label": "Cancel", "default": default.is_none(),
        "translations": {"ar": {"label": "إلغاء"}},
    }));
    let missing = fit(missing.clone());
    let question = serde_json::from_value(json!({
        "id": "runtime-missing",
        "title": format!("{missing} is not installed"),
        "translations": {"ar": {"title": format!("{missing} غير مثبت")}},
        "choices": choices,
    }))?;
    question::sanitize(question).map(Some)
}

/// A launch of `game` was refused. When its own version is missing, `origin` (this host's
/// owner without one) is asked before the refusal is answered, so the app finds the question.
/// The host reads the pin itself: every store refuses with the same code.
pub(super) async fn after_refusal(
    shared: &Arc<Shared>,
    game: &str,
    origin: Option<String>,
    error: &anyhow::Error,
) {
    // The code alone also means another runtime, such as an anti-cheat one.
    if !error.is::<mygs_runners::ToolMissing>() {
        return;
    }
    let (shared, game) = (shared.clone(), game.to_owned());
    if let Err(AskRefusal::Storage(error)) = blocking(move || ask(&shared, game, origin)).await {
        ask_control::log("missing version not asked about", &error);
    }
}

fn from_steam(game: &mygs_library::LibraryGame) -> bool {
    game.source == crate::resolver::STEAM_SOURCE
}

fn ask(shared: &Shared, game: String, origin: Option<String>) -> Result<(), AskRefusal> {
    let root = mygs_runners::CompatibilityConfig::root_from_home()?;
    let Some(pin) = missing_pin(&root, &game)? else {
        return Ok(());
    };
    // What the game would start with once the pin is gone.
    let mut unpinned = mygs_runners::game_settings(&root, &game)?;
    unpinned.runtime = None;
    let default = unpinned
        .effective_runtime(&root)
        .and_then(|config| config.resolve(&config.catalogue()?))
        .ok()
        .flatten();
    let known = shared.library.0.blocking_lock().games();
    let known = known.into_iter().find(|g| g.id == game);
    let steam = known.as_ref().is_some_and(from_steam);
    let facts = facts(&pin, default.as_ref(), steam);
    let Some(question) = question(&facts)? else {
        return Ok(());
    };
    let new = NewRecord {
        subject: Subject::RuntimeMissing {
            game: game.clone(),
            tag: facts.tag,
            kind: facts.kind,
        },
        origin,
        approval: false,
        background: false,
        game: Some(game),
        game_title: known.map(|g| g.name),
        question,
        expires: Some(ask_control::now() + LASTS),
    };
    ask_control::post(shared, new).map(drop)
}

fn tag_of(pin: &mygs_runners::CompatibilityConfig) -> String {
    mygs_runners::version_name(Path::new(&pin.version))
}

/// The game names another version now, or this one is installed (blocking). Settings that
/// cannot be read end nothing.
pub(super) fn over(game: &str, tag: &str) -> bool {
    // Where the refused launch read them.
    mygs_runners::CompatibilityConfig::root_from_home()
        .and_then(|root| over_in(&root, game, tag))
        .unwrap_or(false)
}

fn over_in(root: &Path, game: &str, tag: &str) -> Result<bool> {
    Ok(missing_pin(root, game)?.is_none_or(|pin| tag_of(&pin) != tag))
}

/// `installed` is here now. MyGS keeps its tools in its own folder, and a pin may name the same
/// version in another one, such as Steam's: games whose pin is missing use this copy.
fn repoint(root: &Path, installed: &mygs_runners::Installed) -> Result<()> {
    let family = mygs_runners::family_for_kind(&installed.kind);
    for game in mygs_runners::all_game_settings(root)?.into_keys() {
        let fits = |pin: &mygs_runners::CompatibilityConfig| {
            family.is_some_and(|f| f.id == pin.family) && tag_of(pin) == installed.version
        };
        if missing_pin(root, &game)?.is_some_and(|pin| fits(&pin)) {
            mygs_runners::update_game_settings(root, &game, |settings| {
                if let Some(pin) = settings.runtime.as_mut().filter(|pin| fits(pin)) {
                    pin.version = installed.executable.display().to_string();
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

/// A tool finished installing. Beside its job, so a Play that waits for the job does not wait
/// for the library.
pub(super) fn tool_installed(shared: &Arc<Shared>, release: &Value) {
    let word = |key: &str| release[key].as_str().unwrap_or_default().to_owned();
    let (kind, version) = (word("kind"), word("version"));
    if !mygs_runners::is_proton_kind(&kind) {
        return;
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        let moved = blocking(move || {
            let installed = mygs_runners::RuntimeManager::from_home()?.installed()?;
            let root = mygs_runners::CompatibilityConfig::root_from_home()?;
            let mut installed = installed.iter();
            match installed.find(|i| i.kind == kind && i.version == version) {
                Some(installed) => repoint(&root, installed),
                None => Ok(()),
            }
        });
        if let Err(error) = moved.await {
            ask_control::log("pins not moved to the installed version", &error);
        }
        // A Steam game whose version was missing gets its way to start back.
        super::stores::reload_library(&shared, "tool installed").await;
    });
}

/// The game follows the default again; a version picked since the question stays.
fn use_default(root: &Path, game: &str, tag: &str) -> Result<()> {
    mygs_runners::update_game_settings(root, game, |settings| {
        if settings.runtime.as_ref().is_some_and(|p| tag_of(p) == tag) {
            settings.runtime = None;
        }
        Ok(())
    })
    .map(drop)
}

pub(super) async fn effect(
    shared: &Arc<Shared>,
    (game_id, tag, kind): (&str, &str, Option<&str>),
    choice: &str,
) -> Result<(Finish, Value)> {
    let done = match choice {
        "default" => {
            let (game, tag) = (game_id.to_owned(), tag.to_owned());
            blocking(move || {
                use_default(
                    &mygs_runners::CompatibilityConfig::root_from_home()?,
                    &game,
                    &tag,
                )
            })
            .await?;
            // A Steam scan that met the missing version left no way to start the game.
            let known = shared.library.0.lock().await.games();
            if known.iter().any(|g| g.id == game_id && from_steam(g)) {
                super::stores::reload_library(shared, "compatibility").await;
            }
            json!({"done": "default", "then": "play"})
        }
        "download" => {
            let kind = kind.context("This version has no download")?;
            let registry = shared.stores.registry();
            let queued = registry.list().into_iter().find(|job| {
                let release = &job.payload["release"];
                job.kind == mygs_downloads::JobKind::ToolInstall
                    && !job.phase.finished()
                    && release["kind"] == kind
                    && release["version"] == tag
            });
            match queued {
                // Already on its way; one that was paused goes on.
                Some(job) if job.phase == mygs_downloads::JobPhase::PausedByUser => {
                    registry.resume(&job.id)?
                }
                Some(_) => {}
                None => {
                    shared.stores.tools.start_install(kind, tag).await?;
                }
            }
            json!({"done": "downloading"})
        }
        "cancel" => json!({"done": "cancelled"}),
        _ => bail!("Unknown choice"),
    };
    Ok((Finish::Done, done))
}

/// Every form this question takes.
#[cfg(test)]
pub(super) fn samples() -> Vec<Question> {
    let options = [None, Some("Proton 10".to_owned())];
    let forms = options.iter().flat_map(|default| {
        [None, Some("proton".to_owned())].map(|kind| Facts {
            missing: "Proton 9".into(),
            tag: "proton-9.0".into(),
            default: default.clone(),
            kind,
        })
    });
    forms
        .filter_map(|facts| question(&facts).unwrap())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_page::Reach;

    fn left(default: Option<&str>, kind: Option<&str>) -> Facts {
        Facts {
            missing: "Proton 9".into(),
            tag: "proton-9.0".into(),
            default: default.map(str::to_owned),
            kind: kind.map(str::to_owned),
        }
    }

    #[test]
    fn the_choices_follow_the_facts() {
        let both = left(Some("Proton 10"), Some("proton"));
        let q = question(&both).unwrap().unwrap();
        assert_eq!(q.title, "Proton 9 is not installed");
        let labels: Vec<_> = q.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Use default (Proton 10)", "Download Proton 9", "Cancel"]
        );
        assert_eq!(q.choices[1].reach, Some(Reach::RemoteSwitch));
        assert!(q.choices[0].default);
        let q = question(&left(None, Some("proton"))).unwrap().unwrap();
        let ids: Vec<_> = q.choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["cancel", "download"]);
        assert!(question(&left(None, None)).unwrap().is_none());
        // A name of any length still makes a question.
        let long = Facts {
            missing: "y".repeat(200),
            ..left(Some(&"x".repeat(200)), Some("proton"))
        };
        assert!(question(&long).unwrap().is_some());
    }

    /// A pinned version that is gone offers the default and its own download, by name.
    #[test]
    fn the_facts_name_versions_and_never_paths() {
        let pin = |family: &str, version: &str| mygs_runners::CompatibilityConfig {
            family: family.into(),
            version: version.into(),
            ..Default::default()
        };
        let runner = |kind| mygs_runners::Runner {
            name: "GE-Proton10-27".into(),
            path: "/tools/proton-GE-Proton10-27/proton".into(),
            kind,
            family: "ge-proton".into(),
            version: "GE-Proton10-27".into(),
            managed: true,
            id: None,
        };
        let (proton, wine) = (
            runner(mygs_runners::RunnerKind::Proton),
            runner(mygs_runners::RunnerKind::Wine),
        );
        let gone = pin("ge-proton", "/tools/proton-GE-Proton10-26/proton");
        for steam in [false, true] {
            let facts = facts(&gone, Some(&proton), steam);
            assert_eq!(facts.missing, "GE-Proton10-26");
            assert_eq!(facts.tag, "GE-Proton10-26");
            assert_eq!(facts.default.as_deref(), Some("GE-Proton10-27"));
            assert_eq!(facts.kind.as_deref(), Some("proton"));
        }
        assert!(facts(&gone, Some(&wine), false).default.is_some());
        assert!(facts(&gone, Some(&wine), true).default.is_none());
        let unknown = pin("proton", "/elsewhere/Proton-Mystery/proton");
        let facts = facts(&unknown, None, false);
        assert!(facts.kind.is_none() && facts.default.is_none());
        assert!(!facts.missing.contains('/'));
    }

    #[test]
    fn a_downloaded_version_serves_the_pins_that_named_it_elsewhere() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let pin = |game: &str, path: &str| {
            mygs_runners::update_game_settings(&root, game, |s| {
                s.runtime = Some(mygs_runners::CompatibilityConfig {
                    default_runner: mygs_runners::RunnerKind::Proton,
                    family: "ge-proton".into(),
                    version: dir.path().join(path).display().to_string(),
                    ..Default::default()
                });
                Ok(())
            })
            .unwrap();
        };
        let version = |game: &str| {
            let settings = mygs_runners::game_settings(&root, game).unwrap();
            settings.runtime.unwrap().version
        };
        let (same, other) = ("a".repeat(64), "b".repeat(64));
        pin(&same, "Steam/compatibilitytools.d/GE-Proton10-26/proton");
        pin(&other, "Steam/compatibilitytools.d/GE-Proton10-25/proton");
        let kept = version(&other);
        let executable = dir.path().join("runtimes/proton-GE-Proton10-26/proton");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let installed = mygs_runners::Installed {
            id: "proton-GE-Proton10-26".into(),
            kind: "proton".into(),
            version: "GE-Proton10-26".into(),
            executable: executable.clone(),
        };
        repoint(&root, &installed).unwrap();
        assert_eq!(version(&same), executable.display().to_string());
        assert!(over_in(&root, &same, "GE-Proton10-26").unwrap());
        assert_eq!(version(&other), kept);
    }

    #[test]
    fn use_default_clears_this_pin_only_and_an_installed_version_ends_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (root, game) = (dir.path().join("config"), "a".repeat(64));
        let tool = |tag: &str| dir.path().join(format!("proton-{tag}/proton"));
        let pin = |tag: &str| {
            mygs_runners::update_game_settings(&root, &game, |s| {
                s.runtime = Some(mygs_runners::CompatibilityConfig {
                    default_runner: mygs_runners::RunnerKind::Proton,
                    family: "ge-proton".into(),
                    version: tool(tag).display().to_string(),
                    ..Default::default()
                });
                Ok(())
            })
            .unwrap()
        };
        let pinned = || mygs_runners::game_settings(&root, &game).unwrap().runtime;
        let (old, new) = ("GE-Proton10-26", "GE-Proton10-27");
        pin(old);
        assert!(!over_in(&root, &game, old).unwrap());
        assert!(over_in(&root, &game, new).unwrap(), "another version");
        use_default(&root, &game, new).unwrap();
        assert!(pinned().is_some(), "not the version asked about");
        // Installed by hand.
        std::fs::create_dir_all(tool(old).parent().unwrap()).unwrap();
        std::fs::write(tool(old), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(tool(old), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(over_in(&root, &game, old).unwrap());
        use_default(&root, &game, old).unwrap();
        assert!(pinned().is_none());
        assert!(over_in(&root, &game, old).unwrap());
    }
}
