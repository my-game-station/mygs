//! Provision private Windows environments only after an authorized managed install.
//! Discovery remains read-only and existing progress is never silently replaced.
use crate::OwnedGame;
use anyhow::{Context, Result, ensure};
use mygs_runners::EnvironmentStore;
use std::path::Path;

pub fn prepare_managed_install(
    source_root: &Path,
    environments: &EnvironmentStore,
    config_root: &Path,
    game: &OwnedGame,
    verified_account_id: &str,
) -> Result<Option<String>> {
    if !game.installed || !game.managed || !game.platform.eq_ignore_ascii_case("windows") {
        return Ok(None);
    }
    crate::valid_app(&game.app_id)?;
    ensure!(
        verified_account_id.len() == 17
            && verified_account_id
                .bytes()
                .all(|byte| byte.is_ascii_digit())
            && verified_account_id.parse::<u64>().is_ok(),
        "Verified Steam account is unavailable"
    );
    let installation = game
        .install_path
        .as_deref()
        .context("Steam installation is unavailable")?;
    let reference =
        crate::installation::inspect_installation(source_root, &game.app_id, installation)?;
    if reference.manager != crate::installation::Manager::Mygs {
        return Ok(None);
    }
    ensure!(
        reference.mutation_allowed && reference.platform.as_deref() == Some("windows"),
        "Steam installation changed; verify it before preparing its environment"
    );
    let game_id = mygs_library::sha256_hex(&format!("steam:{}", game.app_id));
    let automatic = format!("steam-account-{verified_account_id}-{}", game.app_id);
    let validate_selected = |selected: &str| -> Result<()> {
        ensure!(
            !selected.starts_with("steam-account-") || selected == automatic,
            "This game's Windows environment belongs to another Steam account. Choose an environment in Game options before playing"
        );
        environments.load(selected)?.ensure_ready()?;
        Ok(())
    };
    let mut chosen = mygs_runners::game_settings(config_root, &game_id)?.environment_id;
    if let Some(shared) = chosen
        .clone()
        .filter(|id| mygs_runners::shared_environment(id))
    {
        let account = crate::environment_account::bound_account(source_root, &shared)?;
        if account.is_some_and(|account| account != verified_account_id) {
            // One Steam account per shared environment: another account's game gets its own prefix.
            mygs_runners::update_game_settings(config_root, &game_id, |settings| {
                if settings.environment_id.as_deref() == Some(&shared) {
                    settings.environment_id = None;
                }
                Ok(())
            })?;
            chosen = None;
        } else {
            let profile = environments.load(&shared)?;
            profile.ensure_ready()?;
            crate::environment_account::bind_shared(
                source_root,
                &shared,
                verified_account_id,
                &profile.prefix,
            )?;
        }
    }
    if let Some(selected) = chosen {
        validate_selected(&selected)?;
        return Ok(Some(selected));
    }
    let steamapps = installation
        .parent()
        .and_then(Path::parent)
        .context("Steam library is unavailable")?;
    let legacy = steamapps.join("compatdata").join(&game.app_id);
    ensure!(
        std::fs::symlink_metadata(&legacy)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "This installation has an existing Windows environment. Select or adopt it in Game options to preserve progress"
    );
    // A previous interrupted completion can leave the empty registered environment.
    // Never reset it or replace existing files. The name binds account and AppID.
    match environments.record(&automatic) {
        Ok(record) => record.profile.ensure_ready()?,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            if let Err(error) = environments.create(&automatic, mygs_runners::WindowsArch::Win64) {
                // Another completion can win creation; accept only its valid same identity.
                environments
                    .record(&automatic)
                    .context(error)?
                    .profile
                    .ensure_ready()?;
            }
        }
        Err(error) => return Err(error),
    }
    let profile = environments.load(&automatic)?;
    if crate::environment_account::validate_environment(
        source_root,
        &automatic,
        verified_account_id,
        &game.app_id,
        &profile.prefix,
    )
    .is_err()
    {
        ensure!(
            std::fs::read_dir(&profile.prefix)?.all(|entry| entry.is_ok_and(|entry| entry
                .file_name()
                == "pfx"
                && entry.file_type().is_ok_and(|kind| kind.is_symlink())
                && std::fs::read_link(entry.path()).is_ok_and(|target| target == Path::new(".")))),
            "This Windows environment contains progress without a verified Steam account binding. Review its account before using it"
        );
        crate::environment_account::bind_environment(
            source_root,
            &automatic,
            verified_account_id,
            &game.app_id,
            &profile.prefix,
        )?;
    }
    let selected = mygs_runners::update_game_settings(config_root, &game_id, |settings| {
        if let Some(current) = settings.environment_id.as_deref() {
            validate_selected(current)?;
        } else {
            settings.environment_id = Some(automatic.clone());
        }
        Ok(())
    })?
    .environment_id;
    // A shared environment is never a game's progress location.
    if let Some(environment_id) = selected
        .as_ref()
        .filter(|id| !mygs_runners::shared_environment(id))
    {
        // A new MyGS install keeps its progress in this environment.
        mygs_library::progress::Store::at(config_root.join("progress")).establish(
            &game_id,
            &format!("steam:{}", game.app_id),
            mygs_library::progress::OWNER,
            mygs_library::progress::Location::MygsEnvironment {
                environment_id: environment_id.clone(),
            },
            mygs_library::progress::Established::Install,
        )?;
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_runners::{GameSettings, WindowsArch, game_settings, save_game_settings};
    use sha1::{Digest, Sha1};
    use std::fs;
    const ACCOUNT: &str = "76561198000000000";
    fn fixture() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        EnvironmentStore,
        OwnedGame,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let source = config.join("steam");
        let content = temp.path().join("library/steamapps/common/Game");
        fs::create_dir_all(&content).unwrap();
        fs::create_dir_all(&source).unwrap();
        let bytes=b"\"AppState\" {\"appid\" \"123\" \"installdir\" \"Game\" \"StateFlags\" \"4\" \"buildid\" \"7\" \"InstalledDepots\" {\"123\" {\"manifest\" \"123456\"}}}";
        fs::write(
            temp.path().join("library/steamapps/appmanifest_123.acf"),
            bytes,
        )
        .unwrap();
        fs::write(source.join("installs.json"),serde_json::to_vec(&serde_json::json!({"123":{"appId":"123","installDir":content,"version":"7","platform":"windows","depots":[{"depotId":"123","manifestId":"123456"}],"manifestHash":format!("{:x}",Sha1::digest(bytes))}})).unwrap()).unwrap();
        let store = EnvironmentStore::new(config.clone(), temp.path().join("data"));
        let game = OwnedGame {
            app_id: "123".into(),
            installed: true,
            managed: true,
            platform: "windows".into(),
            install_path: Some(content),
            ..Default::default()
        };
        (temp, source, store, game)
    }
    #[test]
    fn new_managed_windows_install_gets_an_account_scoped_environment() {
        let (_temp, source, store, game) = fixture();
        let config = source.parent().unwrap();
        let env = prepare_managed_install(&source, &store, config, &game, ACCOUNT)
            .unwrap()
            .unwrap();
        assert_eq!(env, "steam-account-76561198000000000-123");
        assert!(store.load(&env).unwrap().prefix.is_dir());
        assert_eq!(
            game_settings(config, &mygs_library::sha256_hex("steam:123"))
                .unwrap()
                .environment_id,
            Some(env.clone())
        );
        let record = mygs_library::progress::Store::at(config.join("progress"))
            .get(
                &mygs_library::sha256_hex("steam:123"),
                mygs_library::progress::OWNER,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            record.location,
            mygs_library::progress::Location::MygsEnvironment {
                environment_id: env.clone()
            }
        );
        assert_eq!(
            record.established,
            mygs_library::progress::Established::Install
        );
        assert_eq!(
            prepare_managed_install(&source, &store, config, &game, ACCOUNT).unwrap(),
            Some(env)
        );
        assert_eq!(store.list().unwrap().len(), 1);
    }
    #[test]
    fn a_selected_shared_environment_is_bound_on_first_use() {
        let (_temp, source, store, game) = fixture();
        let config = source.parent().unwrap();
        store
            .ensure_shared("ext-ubisoft-connect", "ubisoft")
            .unwrap();
        let id = mygs_library::sha256_hex("steam:123");
        save_game_settings(
            config,
            &id,
            &GameSettings {
                environment_id: Some("ext-ubisoft-connect".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            prepare_managed_install(&source, &store, config, &game, ACCOUNT).unwrap(),
            Some("ext-ubisoft-connect".into())
        );
        assert_eq!(
            crate::environment_account::bound_account(&source, "ext-ubisoft-connect")
                .unwrap()
                .as_deref(),
            Some(ACCOUNT)
        );
        // Progress never points at the whole shared environment.
        assert!(
            mygs_library::progress::Store::at(config.join("progress"))
                .get(&id, mygs_library::progress::OWNER)
                .unwrap()
                .is_none()
        );
        // Another account's game leaves the shared environment for its own prefix.
        assert_eq!(
            prepare_managed_install(&source, &store, config, &game, "76561198000000001").unwrap(),
            Some("steam-account-76561198000000001-123".into())
        );
    }
    #[test]
    fn native_and_external_installs_do_not_create_or_select_prefixes() {
        let (_temp, source, store, mut game) = fixture();
        let config = source.parent().unwrap();
        game.platform = "linux".into();
        assert!(
            prepare_managed_install(&source, &store, config, &game, ACCOUNT)
                .unwrap()
                .is_none()
        );
        game.platform = "windows".into();
        game.managed = false;
        assert!(
            prepare_managed_install(&source, &store, config, &game, ACCOUNT)
                .unwrap()
                .is_none()
        );
        game.managed = true;
        fs::remove_file(source.join("installs.json")).unwrap();
        assert!(
            prepare_managed_install(&source, &store, config, &game, ACCOUNT)
                .unwrap()
                .is_none()
        );
        assert!(store.list().unwrap().is_empty());
    }
    #[test]
    fn selected_environments_and_launch_overrides_are_preserved() {
        let (_temp, source, store, game) = fixture();
        let config = source.parent().unwrap();
        let profile = store.create("chosen", WindowsArch::Win64).unwrap();
        fs::write(profile.prefix.join("save.dat"), b"new progress").unwrap();
        let id = mygs_library::sha256_hex("steam:123");
        save_game_settings(
            config,
            &id,
            &GameSettings {
                environment_id: Some("chosen".into()),
                extra_args: vec!["--existing".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            prepare_managed_install(&source, &store, config, &game, ACCOUNT).unwrap(),
            Some("chosen".into())
        );
        assert_eq!(
            fs::read(profile.prefix.join("save.dat")).unwrap(),
            b"new progress"
        );
        assert_eq!(
            game_settings(config, &id).unwrap().extra_args,
            vec!["--existing"]
        );
        assert_eq!(store.list().unwrap().len(), 1);
    }
    #[test]
    fn another_accounts_default_is_never_reused_or_replaced() {
        let (_temp, source, store, game) = fixture();
        let config = source.parent().unwrap();
        let previous = prepare_managed_install(&source, &store, config, &game, ACCOUNT)
            .unwrap()
            .unwrap();
        assert!(
            prepare_managed_install(&source, &store, config, &game, "76561198000000001")
                .unwrap_err()
                .to_string()
                .contains("another Steam account")
        );
        assert_eq!(
            game_settings(config, &mygs_library::sha256_hex("steam:123"))
                .unwrap()
                .environment_id,
            Some(previous)
        );
        assert_eq!(store.list().unwrap().len(), 1);
    }
    #[test]
    fn existing_legacy_progress_requires_explicit_adoption() {
        let (temp, source, store, game) = fixture();
        let config = source.parent().unwrap();
        let prefix = temp.path().join("library/steamapps/compatdata/123");
        fs::create_dir_all(&prefix).unwrap();
        fs::write(prefix.join("progress"), b"retained").unwrap();
        assert!(
            prepare_managed_install(&source, &store, config, &game, ACCOUNT)
                .unwrap_err()
                .to_string()
                .contains("existing Windows environment")
        );
        assert!(store.list().unwrap().is_empty());
        assert_eq!(fs::read(prefix.join("progress")).unwrap(), b"retained");
    }
    #[test]
    fn invalid_account_or_changed_installation_cannot_publish_environment() {
        let (temp, source, store, game) = fixture();
        let config = source.parent().unwrap();
        assert!(prepare_managed_install(&source, &store, config, &game, "../token").is_err());
        fs::write(
            temp.path().join("library/steamapps/appmanifest_123.acf"),
            b"changed",
        )
        .unwrap();
        assert!(prepare_managed_install(&source, &store, config, &game, ACCOUNT).is_err());
        assert!(store.list().unwrap().is_empty());
    }
}
