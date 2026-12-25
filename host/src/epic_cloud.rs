//! Epic cloud saves around play: the host resolves where the game's saves live
//! from its progress record, backs up before a download and keeps failed uploads pending.
//! The decision and the Legendary transfer are in `mygs_source_epic`.
use crate::operations::progress::{BackupReason, Backups};
use crate::resolver::{EPIC_STORE, ResolvedLaunch};
use anyhow::{Context, Result};
use mygs_library::{
    cloud_record::RecordStore,
    progress::{Location, user_data_subtree},
};
use mygs_store_epic::{CloudChoice, EpicService, SaveFolder};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The cloud saves of a running Epic game, uploaded after it exits.
pub struct EpicCloud {
    service: EpicService,
    folder: SaveFolder,
}

fn applied<'a>(launch: &'a ResolvedLaunch, key: &str) -> Option<&'a Value> {
    // Epic Cloud around play stays host code.
    (launch.session.kind.is_store(EPIC_STORE))
        .then(|| launch.session.applied.get(key))
        .flatten()
}

/// Whether this launch syncs Epic cloud saves before the game starts (set at resolution).
pub fn pending(launch: &ResolvedLaunch) -> bool {
    applied(launch, "epic_cloud") == Some(&Value::Bool(true))
}

/// Before an Epic game starts, under the launch strip's "Syncing saves". An offline launch
/// keeps this host's saves for the next online launch to upload. A conflict or a failed
/// sync stops the launch with the shared Cloud choice.
pub async fn prepare(launch: &ResolvedLaunch) -> Result<Option<EpicCloud>> {
    let text = |key| applied(launch, key).and_then(Value::as_str);
    let (Some(app), Some(root)) = (text("epic_app_name"), text("epic_state_root")) else {
        return Ok(None);
    };
    let offline = applied(launch, "epic_offline") == Some(&Value::Bool(true));
    let service = crate::host_daemon::stores::epic_service(Path::new(root))?;
    if !pending(launch) && !(offline && mygs_store_epic::has_cloud_saves(Path::new(root), app)) {
        unblock(&service, app, &launch.game.id).await?;
        return Ok(None);
    }
    let records = RecordStore::from_home()?;
    if offline {
        service.settle_saves(app).await?;
        if let Err(error) = service.mark_played_offline(app, &records) {
            mygs_library::log::line("epic", &format!("offline play not recorded: {error:#}"));
        }
        return Ok(None);
    }
    let choice = CloudChoice::from_launch_action(text("cloud_action"))?;
    let location = mygs_library::progress::Store::from_home()?
        .location(&launch.game.id)?
        .context("This game's progress location is not recorded yet")?;
    let env = &launch.game.env;
    let plain_wine = env.contains_key("WINEPREFIX")
        && !env.contains_key("PROTONPATH")
        && !env.contains_key("STEAM_COMPAT_DATA_PATH");
    let Some(user) = user_dir(&location, plain_wine, |id| {
        Ok(mygs_runners::EnvironmentStore::from_home()?
            .load(id)?
            .prefix)
    })?
    else {
        unblock(&service, app, &launch.game.id).await?;
        return Ok(None);
    };
    let Some(folder) = service.cloud_save_folder(app, &user).await? else {
        unblock(&service, app, &launch.game.id).await?;
        return Ok(None);
    };
    mygs_library::log::launch_stage("syncing_saves");
    let backups = Backups::from_home()?;
    let game_id = launch.game.id.clone();
    let place = folder.path.clone();
    let backup = move |path: &Path, pinned: bool| back_up(&backups, &game_id, path, &place, pinned);
    service
        .sync_before_play(&folder, &records, choice, &backup)
        .await?;
    // "Play with this host's saves" leaves them for the next launch to upload.
    Ok((choice != CloudChoice::Local).then_some(EpicCloud { service, folder }))
}

/// No question will ever ask about this game's saves, so a download left half in place, which
/// cannot be taken back, must not hold the game for good.
async fn unblock(service: &EpicService, app: &str, game: &str) -> Result<()> {
    let backup = |path: &Path| back_up(&Backups::from_home()?, game, path, path, true);
    service.release_saves(app, &backup).await
}

/// After the game exited: upload this host's new saves. A failed upload stays pending; the
/// host retries it as a `cloud_upload` job and the next launch sends it first.
pub async fn finish(cloud: EpicCloud) {
    let result = async {
        cloud
            .service
            .sync_after_play(&cloud.folder, &RecordStore::from_home()?)
            .await
    }
    .await;
    if let Err(error) = result {
        // The Legendary diagnostic can name the account in a save path; only the summary.
        mygs_library::log::line("epic", &format!("cloud saves not uploaded: {error}"));
        if let Err(error) = cloud.service.note_pending_upload(&cloud.folder.app) {
            mygs_library::log::line("epic", &format!("pending upload not kept: {error:#}"));
        }
    }
}

/// What the Epic store needs from the host for cloud saves, read as `prepare` reads them.
pub fn cloud_host() -> Result<mygs_store_epic::CloudHost> {
    Ok(mygs_store_epic::CloudHost {
        records: std::sync::Arc::new(RecordStore::from_home()?),
        save_user: std::sync::Arc::new(|app: &str| {
            let Some(location) = mygs_library::progress::Store::from_home()?
                .location(&mygs_store_epic::record_game_id(app))?
            else {
                return Ok(None);
            };
            // After play: the prefix exists, so the runner need not be known.
            user_dir(&location, false, |id| {
                Ok(mygs_runners::EnvironmentStore::from_home()?
                    .load(id)?
                    .prefix)
            })
        }),
        backup: std::sync::Arc::new(|app: &str, path: &Path, place: &Path, pinned: bool| {
            let backups = Backups::from_home()?;
            back_up(
                &backups,
                &mygs_store_epic::record_game_id(app),
                path,
                place,
                pinned,
            )
        }),
    })
}

/// The side of an Epic save that goes. `pinned`: kept whatever the limits, as Steam's losing
/// side is. `place` is the game's save folder, where a restore puts it; Epic's side lies
/// in a private folder.
fn back_up(backups: &Backups, game: &str, path: &Path, place: &Path, pinned: bool) -> Result<()> {
    let reason = BackupReason::CloudDownload;
    if !pinned {
        return backups.create(game, reason, path, &|| false).map(drop);
    }
    if !path.try_exists()? {
        return Ok(());
    }
    let (mut files, mut folders) = (vec![], vec![PathBuf::new()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(path.join(&folder))? {
            let entry = entry?;
            let name = folder.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                folders.push(name);
            } else {
                files.push(name);
            }
        }
    }
    if files.is_empty() {
        return Ok(());
    }
    backups
        .create_pinned_for(game, reason, path, place, &files)
        .map(drop)
}

/// The retry a `cloud_upload` job runs for one app's pending upload.
pub async fn retry(service: &EpicService, app: &str) -> Result<()> {
    if service.gone(app) {
        return service.forget_pending_upload(app);
    }
    let location = mygs_library::progress::Store::from_home()?
        .location(&mygs_store_epic::record_game_id(app))?;
    let folder = match location {
        Some(location) => match user_dir(&location, false, |id| {
            Ok(mygs_runners::EnvironmentStore::from_home()?
                .load(id)?
                .prefix)
        })? {
            Some(user) => service.cloud_save_folder(app, &user).await?,
            None => None,
        },
        None => None,
    };
    match folder {
        Some(folder) => {
            service
                .retry_upload(&folder, &RecordStore::from_home()?)
                .await
        }
        // The game no longer has cloud saves on this host: nothing is left to send.
        None => service.forget_pending_upload(app),
    }
}

/// The Windows user directory of a recorded progress location; none for a native game.
/// Proton names the user `steamuser`; a plain Wine prefix uses the login name.
/// `plain_wine`: the game is about to run with plain Wine, which sets up a fresh prefix at
/// its root (never under `pfx`).
pub fn user_dir(
    location: &Location,
    plain_wine: bool,
    environment_prefix: impl FnOnce(&str) -> Result<PathBuf>,
) -> Result<Option<PathBuf>> {
    let prefix = match location {
        Location::Home(_) => return Ok(None),
        Location::StorePrefix { prefix, .. } | Location::Prefix { prefix } => prefix.clone(),
        Location::MygsEnvironment { environment_id } => environment_prefix(environment_id)?,
    };
    let login = std::env::var_os("USER")
        .filter(|name| !name.is_empty() && Path::new(name).components().count() == 1);
    if plain_wine
        && !prefix.join("drive_c").exists()
        && std::fs::symlink_metadata(prefix.join("pfx")).is_err()
    {
        return Ok(login.map(|name| prefix.join("drive_c/users").join(name)));
    }
    let proton = user_data_subtree(&prefix);
    let wine = login
        .and_then(|name| Some(proton.parent()?.join(name)))
        .filter(|path| !proton.is_dir() && path.is_dir());
    Ok(Some(wine.unwrap_or(proton)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_library::progress::HomeRoots;

    #[test]
    fn a_pinned_backup_holds_every_file_of_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        std::fs::create_dir_all(saves.join("deep")).unwrap();
        std::fs::write(saves.join("a.sav"), "a").unwrap();
        std::fs::write(saves.join("deep/b.cfg"), "b").unwrap();
        let backups = Backups::at(dir.path().join("backups"));
        for pinned in [false, true] {
            back_up(&backups, "game", &saves, &saves, pinned).unwrap();
            let kept = backups.list("game").unwrap();
            assert_eq!((kept.len(), kept[0].pinned, kept[0].bytes), (1, pinned, 2));
        }
        // Nothing there is nothing to keep; what cannot be read whole is no backup.
        let none = dir.path().join("none");
        back_up(&backups, "game", &none, &none, true).unwrap();
        std::fs::create_dir_all(none.join("empty")).unwrap();
        back_up(&backups, "game", &none, &none, true).unwrap();
        assert_eq!(backups.list("game").unwrap().len(), 1);
        let file = saves.join("a.sav");
        assert!(back_up(&backups, "game", &file, &file, true).is_err());
    }

    #[test]
    fn saves_resolve_inside_the_recorded_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("epic/prefixes/app");
        std::fs::create_dir_all(own.join("pfx/drive_c/users/steamuser")).unwrap();
        assert_eq!(
            user_dir(
                &Location::Prefix {
                    prefix: own.clone()
                },
                true,
                |_| unreachable!()
            )
            .unwrap(),
            Some(own.join("pfx/drive_c/users/steamuser"))
        );
        let environment = dir.path().join("env/prefix");
        std::fs::create_dir_all(environment.join("drive_c/users/steamuser")).unwrap();
        std::os::unix::fs::symlink(".", environment.join("pfx")).unwrap();
        let location = Location::MygsEnvironment {
            environment_id: "epic-env".into(),
        };
        assert_eq!(
            user_dir(&location, false, |id| {
                assert_eq!(id, "epic-env");
                Ok(environment.clone())
            })
            .unwrap(),
            Some(environment.join("drive_c/users/steamuser"))
        );
        let native = Location::Home(HomeRoots::for_home("/home/owner".into()));
        assert_eq!(user_dir(&native, true, |_| unreachable!()).unwrap(), None);

        // A fresh prefix: plain Wine sets it up at its root, Proton under `pfx`.
        let root = dir.path().join("epic/prefixes/fresh");
        std::fs::create_dir_all(&root).unwrap();
        let fresh = Location::Prefix {
            prefix: root.clone(),
        };
        let login = std::env::var("USER")
            .ok()
            .filter(|name| !name.is_empty() && !name.contains('/'));
        assert_eq!(
            user_dir(&fresh, true, |_| unreachable!()).unwrap(),
            login.map(|name| root.join("drive_c/users").join(name))
        );
        assert_eq!(
            user_dir(&fresh, false, |_| unreachable!()).unwrap(),
            Some(root.join("pfx/drive_c/users/steamuser"))
        );
    }

    #[tokio::test]
    async fn only_an_epic_cloud_launch_syncs_saves_before_it_starts() {
        use crate::launch_progress::{Plan, stages};
        let game: mss_session::Game = serde_json::from_value(serde_json::json!({
            "id": "epic1", "name": "Fixture", "executable": "/games/a"
        }))
        .unwrap();
        let mut launch = ResolvedLaunch {
            game,
            session: crate::resolver::SessionPlan::epic(),
        };
        assert!(!pending(&launch));
        // Nothing to sync: no state is read and nothing is returned.
        assert!(prepare(&launch).await.unwrap().is_none());
        launch
            .session
            .applied
            .insert("epic_cloud".into(), serde_json::json!(true));
        assert!(pending(&launch));
        assert_eq!(
            stages(Plan::of(&launch, || false)),
            ["checking", "syncing_saves", "starting_game", "playing"]
        );
        launch.session.kind = crate::resolver::SessionKind::Local;
        assert!(!pending(&launch));
    }
}
