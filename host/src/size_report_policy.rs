//! Game launch environment for the optional Vulkan and OpenGL size reporters.
use anyhow::{Context, Result, ensure};
use mss_session::Game;
use serde::Deserialize;
use std::{
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

#[derive(Deserialize)]
struct Catalogue {
    version: u8,
    titles: Vec<Evidence>,
}
// Older catalogues have hashes and launch fingerprints. Those no longer gate
// size reporting. Only an explicit blocked title is policy evidence.
#[derive(Deserialize)]
struct Evidence {
    game_id: String,
    status: Status,
}
#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Verified,
    Blocked,
}
fn known_anti_cheat(game: &Game) -> Result<bool> {
    if game.env.get("MYGS_ANTI_CHEAT").is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "vac" | "eac" | "battleye" | "known"
        )
    }) {
        return Ok(true);
    }
    // Valve lists VAC for AppID 730 and documents CS2 Trusted Mode's restrictions:
    // https://help.steampowered.com/en/faqs/view/09A0-4879-4353-EF95
    if game.env.get("SteamAppId").is_some_and(|id| id == "730") {
        return Ok(true);
    }
    if let Some(cwd) = game.cwd.as_deref() {
        for marker in ["EasyAntiCheat", "EasyAntiCheat_EOS", "BattlEye"] {
            match fs::symlink_metadata(cwd.join(marker)) {
                Ok(_) => return Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(false)
}
fn catalogue_blocks(root: &Path, game: &Game) -> Result<bool> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join("capture-evidence.json"))
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o022 == 0
            && metadata.len() <= 64 * 1024,
        "Invalid size-report policy"
    );
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 64 * 1024, "Invalid size-report policy");
    let catalogue: Catalogue = serde_json::from_slice(&bytes)?;
    ensure!(
        catalogue.version == 1 && catalogue.titles.len() <= 128,
        "Invalid size-report policy"
    );
    ensure!(
        catalogue
            .titles
            .iter()
            .all(|record| !record.game_id.is_empty()
                && record.game_id.len() <= 256
                && !record.game_id.chars().any(char::is_control)),
        "Invalid size-report policy"
    );
    Ok(catalogue
        .titles
        .iter()
        .any(|record| record.game_id == game.id && record.status == Status::Blocked))
}

/// Why injection is skipped, with the cause of a policy that could not be read.
fn skip_reason(blocked: Result<bool>) -> Option<String> {
    match blocked {
        Ok(false) => None,
        Ok(true) => Some("anti-cheat policy refused injection".to_owned()),
        Err(error) => Some(format!(
            "could not verify the size-report policy: {error:#}"
        )),
    }
}

pub(super) fn environment(
    root: Option<&Path>,
    game: &Game,
    dir: &Path,
    report: &Path,
) -> Vec<(String, String)> {
    let blocked = root
        .context("size-report policy root unavailable")
        .and_then(|root| Ok(known_anti_cheat(game)? || catalogue_blocks(root, game)?));
    if let Some(reason) = skip_reason(blocked) {
        mygs_library::log::line(
            "host",
            &format!("MyGS game size reporting skipped: {reason}"),
        );
        return Vec::new();
    }

    let mut env = mss_vulkan_layer::report_only_environment(dir, report);
    if let Some((_, value)) = env.iter_mut().find(|(key, _)| key == "LD_PRELOAD") {
        *value = mss_vulkan_layer::preload(dir, game.env.get("LD_PRELOAD").map(String::as_str));
    }
    env.extend(
        crate::gamescope_env::wine_fullscreen_for_size_report(&game.env)
            .map(|(key, value)| (key.into(), value.into())),
    );
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Game) {
        let dir = tempfile::tempdir().unwrap();
        let game = Game {
            id: "fixture".into(),
            name: "Fixture".into(),
            executable: dir.path().join("game"),
            args: vec![],
            cwd: Some(dir.path().join("game-root")),
            env: BTreeMap::from([("LD_PRELOAD".into(), "existing.so".into())]),
            process_visibility: mss_session::ProcessVisibility::Private,
        };
        fs::create_dir(game.cwd.as_ref().unwrap()).unwrap();
        (dir, game)
    }

    fn launch_env(dir: &Path, game: &Game) -> BTreeMap<String, String> {
        environment(Some(dir), game, dir, &dir.join("size"))
            .into_iter()
            .collect()
    }

    #[test]
    fn trusted_anti_cheat_hints_skip_size_report_injection() {
        let (dir, mut game) = fixture();
        for value in ["vac", " eac ", "battleye", "known", "VAC"] {
            game.env.insert("MYGS_ANTI_CHEAT".into(), value.into());
            assert!(launch_env(dir.path(), &game).is_empty(), "{value}");
        }
    }

    #[test]
    fn clean_game_gets_size_report_environment_and_keeps_its_preload() {
        let (dir, game) = fixture();
        let env = launch_env(dir.path(), &game);
        assert_eq!(env["MYGS_VK_SIZE_REPORT"], "1");
        assert_eq!(
            env["MYGS_VK_REPORT"],
            dir.path().join("size").display().to_string()
        );
        assert_eq!(
            env["VK_ADD_IMPLICIT_LAYER_PATH"],
            dir.path().display().to_string()
        );
        assert_eq!(
            env["LD_PRELOAD"],
            format!(
                "{}:existing.so",
                dir.path().join("libmygs_gl_capture.so").display()
            )
        );
    }

    #[test]
    fn protected_steam_title_and_game_directory_markers_skip_injection() {
        let (dir, mut game) = fixture();
        game.env.insert("SteamAppId".into(), "730".into());
        assert!(launch_env(dir.path(), &game).is_empty());
        game.env.remove("SteamAppId");

        fs::create_dir(dir.path().join("BattlEye")).unwrap();
        assert!(!launch_env(dir.path(), &game).is_empty());
        for marker in ["EasyAntiCheat", "EasyAntiCheat_EOS", "BattlEye"] {
            let path = game.cwd.as_ref().unwrap().join(marker);
            fs::create_dir(&path).unwrap();
            assert!(launch_env(dir.path(), &game).is_empty(), "{marker}");
            fs::remove_dir(path).unwrap();
        }
    }

    #[test]
    fn only_blocked_titles_are_excluded_by_a_valid_legacy_catalogue() {
        let (dir, mut game) = fixture();
        let path = dir.path().join("capture-evidence.json");
        fs::write(
            path,
            r#"{"version":1,"titles":[{"game_id":"fixture","status":"blocked"},{"game_id":"other","status":"verified","old_hash":"outdated"}]}"#,
        )
        .unwrap();
        assert!(launch_env(dir.path(), &game).is_empty());
        game.id = "other".into();
        assert!(!launch_env(dir.path(), &game).is_empty());
    }

    #[test]
    fn invalid_catalogues_skip_injection() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, game) = fixture();
        let path = dir.path().join("capture-evidence.json");
        for contents in ["not json", r#"{"version":2,"titles":[]}"#] {
            fs::write(&path, contents).unwrap();
            assert!(launch_env(dir.path(), &game).is_empty());
        }
        fs::write(&path, r#"{"version":1,"titles":[]}"#).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(launch_env(dir.path(), &game).is_empty());
        // The log line keeps the cause.
        assert_eq!(
            skip_reason(catalogue_blocks(dir.path(), &game)).unwrap(),
            "could not verify the size-report policy: Invalid size-report policy"
        );
    }
}
