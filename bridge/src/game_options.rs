//! Atomic user-facing patches preserve execution ownership and unrelated settings.
use anyhow::{Context, Result, ensure};
use mygs_runners::GameSettings;
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};

pub(crate) fn keep_runtime(root: &Path, id: &str, runner_id: &str) -> Result<GameSettings> {
    mygs_runners::update_game_settings(root, id, |settings| {
        let effective = settings.effective_runtime(root)?;
        settings.runtime = Some(mygs_runners::with_attempt_runner(
            effective,
            Some(runner_id),
        )?);
        Ok(())
    })
}

pub(crate) fn save(
    root: &Path,
    id: &str,
    settings: GameSettings,
    fields: Option<&Value>,
) -> Result<GameSettings> {
    let fields = fields
        .map(|value| -> Result<BTreeSet<&str>> {
            let names = value
                .as_array()
                .context("Game setting fields must be an array")?;
            ensure!(names.len() <= 4, "Too many game setting fields");
            let mut selected = BTreeSet::new();
            for name in names {
                let name = name.as_str().context("Invalid game setting field")?;
                ensure!(
                    matches!(
                        name,
                        "runtime" | "extraArgs" | "environmentId" | "components"
                    ),
                    "Unknown game setting field"
                );
                ensure!(selected.insert(name), "Duplicate game setting field");
            }
            Ok(selected)
        })
        .transpose()?;
    // A game follows the default or pins one installed version; no own Latest.
    ensure!(
        settings.runtime.as_ref().is_none_or(|runtime| {
            runtime.version != "latest"
                || runtime.default_runner == mygs_runners::RunnerKind::Native
        }),
        "Choose Default or an installed version"
    );
    mygs_runners::update_game_settings(root, id, |current| {
        if let Some(fields) = fields {
            for field in fields {
                match field {
                    "runtime" => current.runtime = settings.runtime.clone(),
                    "extraArgs" => current.extra_args = settings.extra_args.clone(),
                    "environmentId" => current.environment_id = settings.environment_id.clone(),
                    "components" => current.components = settings.components.clone(),
                    _ => unreachable!("field names were validated"),
                }
            }
        } else {
            // Full saves replace the compatibility fields while retaining the registry
            // settings and the managed GE-Proton state used by the host's launches.
            *current = GameSettings {
                play: current.play.take(),
                perf: std::mem::take(&mut current.perf),
                proton: current.proton.take(),
                env: std::mem::take(&mut current.env),
                reserve_controllers: current.reserve_controllers.take(),
                frame_generation_multiplier: current.frame_generation_multiplier.take(),
                game_fps_multiple: current.game_fps_multiple.take(),
                virtual_pad: current.virtual_pad.take(),
                pad_mouse_hold: current.pad_mouse_hold.take(),
                inputs: std::mem::take(&mut current.inputs),
                builds: current.builds.take(),
                automatic_updates: current.automatic_updates.take(),
                channel: current.channel.take(),
                pinned: current.pinned.take(),
                ..settings
            };
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_runners::{
        CompatibilityConfig, ComponentChoice, ComponentSettings, PlaySettings, Runner, RunnerKind,
    };
    use serde_json::json;
    use std::{fs, os::unix::fs::PermissionsExt};
    #[test]
    fn a_full_client_save_keeps_the_host_owned_ge_proton_state() {
        let temp = tempfile::tempdir().unwrap();
        let id = "ab".repeat(32);
        let state = mygs_runners::ProtonState {
            current: "/tools/proton-GE-Proton10-25/proton".into(),
            worked: true,
            ..Default::default()
        };
        mygs_runners::update_game_settings(temp.path(), &id, |settings| {
            settings.proton = Some(state.clone());
            // An extension game's inputs, builds, update choices and pin are the host's too.
            settings.inputs.insert("dump".into(), "/games/dump".into());
            settings.builds = Some(Default::default());
            settings.automatic_updates = Some(false);
            settings.channel = Some("nightly".into());
            settings.pinned = Some("1.0".into());
            Ok(())
        })
        .unwrap();
        let saved = save(temp.path(), &id, initial(), None).unwrap();
        assert_eq!(saved.proton, Some(state));
        assert_eq!(saved.inputs.len(), 1);
        assert!(saved.builds.is_some());
        assert_eq!(saved.automatic_updates, Some(false));
        assert_eq!(saved.channel.as_deref(), Some("nightly"));
        assert_eq!(saved.pinned.as_deref(), Some("1.0"));
    }
    fn initial() -> GameSettings {
        GameSettings {
            environment_id: Some("newly-imported".into()),
            runtime: Some(CompatibilityConfig {
                version: "/fixture/proton".into(),
                ..Default::default()
            }),
            extra_args: vec!["--retain".into()],
            components: Some(ComponentSettings {
                dxvk: ComponentChoice::Disabled,
                ..Default::default()
            }),
            play: Some(PlaySettings {
                fps: Some(60),
                ..Default::default()
            }),
            env: vec![],
            proton: None,
            reserve_controllers: None,
            frame_generation_multiplier: None,
            game_fps_multiple: None,
            virtual_pad: None,
            perf: Default::default(),
            ..Default::default()
        }
    }
    #[test]
    fn a_full_client_save_keeps_the_registry_owned_environment_variables() {
        let temp = tempfile::tempdir().unwrap();
        let id = "ab".repeat(32);
        mygs_runners::update_game_settings(temp.path(), &id, |settings| {
            settings.env = vec!["DXVK_HUD=fps".into()];
            settings.reserve_controllers = Some(true);
            settings.game_fps_multiple = Some(2);
            settings.virtual_pad = Some("xbox".into());
            settings.pad_mouse_hold = Some(false);
            Ok(())
        })
        .unwrap();
        let saved = save(temp.path(), &id, initial(), None).unwrap();
        assert_eq!(saved.env, vec!["DXVK_HUD=fps"]);
        assert_eq!(saved.reserve_controllers, Some(true));
        assert_eq!(saved.game_fps_multiple, Some(2));
        assert_eq!(saved.virtual_pad.as_deref(), Some("xbox"));
        assert_eq!(saved.pad_mouse_hold, Some(false));
    }
    #[test]
    fn stale_runtime_patch_keeps_newly_imported_environment_and_other_fields() {
        let temp = tempfile::tempdir().unwrap();
        let id = "ab".repeat(32);
        let before = initial();
        mygs_runners::save_game_settings(temp.path(), &id, &before).unwrap();
        let stale = GameSettings {
            environment_id: Some("old-selection".into()),
            ..Default::default()
        };
        let after = save(temp.path(), &id, stale, Some(&json!(["runtime"]))).unwrap();
        assert_eq!(after.environment_id, before.environment_id);
        assert_eq!(after.components, before.components);
        assert_eq!(after.extra_args, before.extra_args);
        assert_eq!(json!(after.play), json!(before.play));
        assert!(after.runtime.is_none());
    }
    #[test]
    fn explicit_environment_patch_and_legacy_full_replace_remain_supported() {
        let temp = tempfile::tempdir().unwrap();
        let id = "ab".repeat(32);
        mygs_runners::save_game_settings(temp.path(), &id, &initial()).unwrap();
        let chosen = GameSettings {
            environment_id: Some("explicit-copy".into()),
            ..Default::default()
        };
        let after = save(temp.path(), &id, chosen, Some(&json!(["environmentId"]))).unwrap();
        assert_eq!(after.environment_id.as_deref(), Some("explicit-copy"));
        assert_eq!(after.extra_args, vec!["--retain"]);
        let after = save(temp.path(), &id, GameSettings::default(), None).unwrap();
        assert!(after.environment_id.is_none());
    }
    #[test]
    fn invalid_patch_fields_leave_stored_settings_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let id = "ab".repeat(32);
        mygs_runners::save_game_settings(temp.path(), &id, &initial()).unwrap();
        let file = temp.path().join("compatibility-games.json");
        let before = fs::read(&file).unwrap();
        for fields in [
            json!(["unknown"]),
            json!(["runtime", "runtime"]),
            json!([null]),
            json!({"runtime":true}),
            Value::Null,
        ] {
            assert!(save(temp.path(), &id, GameSettings::default(), Some(&fields)).is_err());
            assert_eq!(fs::read(&file).unwrap(), before);
        }
    }
    #[test]
    fn a_game_cannot_save_its_own_latest() {
        let temp = tempfile::tempdir().unwrap();
        let id = "ab".repeat(32);
        let mut latest = initial();
        latest.runtime = Some(CompatibilityConfig::default());
        assert!(save(temp.path(), &id, latest, Some(&json!(["runtime"]))).is_err());
        assert!(
            mygs_runners::game_settings(temp.path(), &id)
                .unwrap()
                .runtime
                .is_none()
        );
    }
    #[test]
    fn kept_runtime_changes_only_runtime_in_current_record() {
        let temp = tempfile::tempdir().unwrap();
        let id = "ab".repeat(32);
        let path = temp.path().join("wine");
        fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let config = CompatibilityConfig {
            default_runner: RunnerKind::Wine,
            family: "wine".into(),
            custom_runner_paths: vec![path.clone()],
            ..Default::default()
        };
        config.save(temp.path()).unwrap();
        let mut before = initial();
        before.runtime = None;
        mygs_runners::save_game_settings(temp.path(), &id, &before).unwrap();
        let runner = Runner {
            name: "fixture".into(),
            path: path.clone(),
            kind: RunnerKind::Wine,
            family: "wine".into(),
            version: "fixture".into(),
            managed: false,
            id: None,
        };
        let after = keep_runtime(
            temp.path(),
            &id,
            &mygs_runners::installed_runner_id(&runner),
        )
        .unwrap();
        assert_eq!(after.environment_id, before.environment_id);
        assert_eq!(after.components, before.components);
        assert_eq!(after.extra_args, before.extra_args);
        assert_eq!(after.play.unwrap().fps, Some(60));
        assert_eq!(after.runtime.unwrap().version, path.to_str().unwrap());
    }
}
