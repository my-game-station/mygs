//! The Epic library: the owned and installed lists Legendary reports, merged into games.
use super::*;

pub(super) fn string_array(output: &Value, key: &str) -> Result<Vec<String>> {
    let Some(value) = output.get(key) else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .context("Invalid game launch argument list")?;
    ensure!(values.len() <= 1024, "Too many game launch arguments");
    values
        .iter()
        .map(|v| {
            v.as_str()
                .filter(|s| s.len() <= 32768 && !s.contains('\0'))
                .map(str::to_owned)
                .context("Invalid game launch argument")
        })
        .collect()
}

pub(super) fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_control() || *c == '\n')
                .take(16384)
                .collect()
        })
}

pub(super) fn merge_library(owned: &Value, installed: &Value) -> Result<EpicLibrary> {
    let rows = owned
        .as_array()
        .context("Legendary returned an invalid library")?;
    ensure!(
        rows.len() <= 50000,
        "Epic library exceeds the supported size"
    );
    let mut seen = BTreeSet::new();
    let mut games = Vec::new();
    for row in rows {
        let app_name = text(row, "app_name").context("Epic library entry has no app name")?;
        valid_app(&app_name)?;
        if !seen.insert(app_name.clone()) {
            continue;
        }
        let metadata = row.get("metadata").unwrap_or(&Value::Null);
        if metadata.get("mainGameItem").is_some() {
            continue;
        }
        let images = metadata.get("keyImages").and_then(Value::as_array);
        let image = images
            .and_then(|images| {
                [
                    "DieselGameBoxTall",
                    "OfferImageTall",
                    "DieselGameBox",
                    "Thumbnail",
                    "OfferImageWide",
                ]
                .into_iter()
                .find_map(|kind| {
                    images
                        .iter()
                        .find(|v| v["type"] == kind)
                        .and_then(|v| v.get("url"))
                        .and_then(Value::as_str)
                })
                .or_else(|| {
                    images
                        .iter()
                        .find_map(|v| v.get("url").and_then(Value::as_str))
                })
            })
            .filter(|url| url.starts_with("https://") && !url.chars().any(char::is_control))
            .map(str::to_owned);
        let available_version = row
            .pointer("/asset_infos/Windows/build_version")
            .or_else(|| row.pointer("/asset_info/build_version"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        games.push(EpicGame {
            title: text(row, "app_title").unwrap_or_else(|| app_name.clone()),
            app_name,
            installed: false,
            install_path: None,
            executable: None,
            version: None,
            available_version,
            platform: "Windows".into(),
            install_size: 0,
            cover_url: image,
            description: text(metadata, "description"),
            can_run_offline: false,
            platforms: build_platforms(row),
            owner: None,
            update_size: None,
            cloud_saves: false,
            catalog_id: text(metadata, "id"),
        });
    }
    apply_installed(&mut games, installed)?;
    // Build versions are platform-specific. Resolve them after installed
    // metadata selected the platform, retaining Windows for uninstalled games.
    let by_app: BTreeMap<&str, &Value> = rows
        .iter()
        .filter_map(|row| row["app_name"].as_str().map(|app| (app, row)))
        .collect();
    for game in &mut games {
        if let Some(row) = by_app.get(game.app_name.as_str()) {
            game.available_version = row
                .get("asset_infos")
                .and_then(|assets| assets.get(&game.platform))
                .and_then(|asset| text(asset, "build_version"))
                .or_else(|| {
                    (game.platform == "Windows")
                        .then(|| {
                            row.get("asset_info")
                                .and_then(|asset| text(asset, "build_version"))
                        })
                        .flatten()
                });
        }
    }
    games.sort_by_cached_key(|g| g.title.to_lowercase());
    Ok(EpicLibrary {
        games,
        synced_at: Some(now()),
    })
}

/// Platforms Epic has a build of this game for.
pub(super) fn build_platforms(row: &Value) -> Vec<String> {
    let mut platforms: Vec<String> = row
        .get("asset_infos")
        .and_then(Value::as_object)
        .map(|assets| {
            assets
                .keys()
                .filter(|p| matches!(p.as_str(), "Windows" | "Linux" | "Mac"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if platforms.is_empty() && row.get("asset_info").is_some() {
        platforms.push("Windows".into());
    }
    platforms
}

pub(super) fn apply_installed(games: &mut [EpicGame], installed: &Value) -> Result<()> {
    let rows = installed
        .as_array()
        .context("Legendary returned an invalid installed game list")?;
    for game in games {
        let record = rows
            .iter()
            .find(|r| r.get("app_name").and_then(Value::as_str) == Some(&game.app_name));
        game.installed = record.is_some();
        game.install_path = record
            .and_then(|r| text(r, "install_path"))
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        game.executable = record.and_then(|r| text(r, "executable"));
        game.version = record.and_then(|r| text(r, "version"));
        game.platform = record
            .and_then(|r| text(r, "platform"))
            .unwrap_or_else(|| "Windows".into());
        game.install_size = record
            .and_then(|r| r.get("install_size"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        game.can_run_offline = record
            .and_then(|r| r.get("can_run_offline"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    }
    Ok(())
}

pub(super) fn epic_game_id(app: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(format!("epicgames:{app}").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
