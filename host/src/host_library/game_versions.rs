//! Versions and channels of extension games (protocol 3). The extension only
//! reports versions (`versions.list`, `updates.check`) and runs the job MyGS starts; MyGS decides
//! when (`host_daemon::game_updates`). The game's channel and pinned version live in its
//! settings (`GameSettings.channel`, `GameSettings.pinned`).
use super::page::{adapter_refusal, item_unknown};
use super::page_jobs::disabled;
use super::{HostLibrary, InProcessLibrary, PageOf, PageTarget, Refusal};
use mygs_extension::protocol::JobPlanParams;
use mygs_extension::protocol3::{GameEntryV3, VersionInfo};
use mygs_runners::GameSettings;
use mygs_store_contract::codes;
use serde_json::{Value, json};

/// The version a game runs now: its build's, else its entry's.
pub(crate) fn current_version(entry: &GameEntryV3) -> Option<String> {
    entry
        .build
        .as_ref()
        .and_then(|b| b.version.clone())
        .or_else(|| entry.base.version.clone())
}

/// The game's channel: the owner's choice when the game still offers it, else its first.
pub(crate) fn channel(entry: &GameEntryV3, settings: &GameSettings) -> Option<String> {
    settings
        .channel
        .as_ref()
        .filter(|c| entry.channels.contains(c))
        .or(entry.channels.first())
        .cloned()
}

/// What one `updates.check` found for a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdateCheck {
    pub current: Option<String>,
    /// The newest version on the game's channel, when it differs from the current one.
    pub available: Option<String>,
    pub pinned: Option<String>,
    /// The game's own automatic updates value; `None` follows the host's.
    pub automatic: Option<bool>,
}

impl HostLibrary {
    /// Installed (or built) extension games that have update channels, by `/mygs/v1` id.
    pub(crate) fn update_candidates(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| e.game.installed)
            .filter(|e| {
                e.extension()
                    .and_then(|ext| self.extensions.get(ext))
                    .and_then(|ext| ext.v3.get(&e.game.source_id))
                    .is_some_and(|v3| !v3.channels.is_empty())
            })
            .map(|e| e.game_id.clone())
            .collect()
    }

    /// Remember (or forget) a newer version for the library route; true when it changed.
    pub(crate) fn mark_update(&mut self, game_id: &str, version: Option<String>) -> bool {
        match version {
            Some(v) => self.updates.insert(game_id.into(), v.clone()) != Some(v),
            None => self.updates.remove(game_id).is_some(),
        }
    }

    /// The library route's `update_available` and `channels` for an extension game.
    pub(super) fn version_fields(&self, ext: &str, source_id: &str, game_id: &str, v: &mut Value) {
        let Some(entry) = self.extensions.get(ext).and_then(|x| x.v3.get(source_id)) else {
            return;
        };
        if !entry.channels.is_empty() {
            v["channels"] = json!(entry.channels);
        }
        // A finished update leaves an old mark behind until the next check.
        if let Some(version) = self
            .updates
            .get(game_id)
            .filter(|v| Some(*v) != current_version(entry).as_ref())
        {
            v["update_available"] = json!(version);
        }
    }
}

async fn settings_of(target: &PageTarget) -> Result<GameSettings, Refusal> {
    let (config, game_id) = (
        target.config.clone(),
        target.game_id.clone().unwrap_or_default(),
    );
    tokio::task::spawn_blocking(move || mygs_runners::game_settings(&config, &game_id))
        .await
        .map_err(|e| storage(e.into()))?
        .map_err(storage)
}

fn storage(e: anyhow::Error) -> Refusal {
    mygs_library::log::line("host", &format!("myhost: game settings: {e:#}"));
    Refusal::new(500, codes::STORAGE, "The game's settings cannot be used.")
}

/// A protocol 3 game target with channels, and its entry.
async fn versioned(
    library: &InProcessLibrary,
    game_id: &str,
) -> Result<(PageTarget, GameEntryV3), Refusal> {
    let target = library.target(PageOf::Game(game_id)).await?;
    if target.disabled {
        return Err(disabled());
    }
    let entry = target
        .v3
        .clone()
        .filter(|e| !e.channels.is_empty())
        .ok_or_else(item_unknown)?;
    Ok((target, entry))
}

/// `updates.check {game, channel}`: the newest version on the channel, or none.
pub(crate) async fn newest(
    target: &PageTarget,
    channel: Option<&str>,
) -> Result<Option<String>, Refusal> {
    let _hold = target.supervisor.hold();
    let reply = target
        .supervisor
        .call(
            "updates.check",
            json!({"game": target.game, "channel": channel}),
        )
        .await
        .map_err(|e| adapter_refusal(&target.ext, "updates.check", e))?;
    match &reply["version"] {
        Value::Null => Ok(None),
        Value::String(v) if mygs_page::validate::short_line(v, 32) => Ok(Some(v.clone())),
        _ => Err(adapter_refusal(
            &target.ext,
            "updates.check",
            anyhow::anyhow!("invalid version"),
        )),
    }
}

/// The version an update job installs: the pinned one when the game does not run it yet, else
/// the newest on the channel. Going to the newest past a pin ends the pin once the job is
/// accepted (`end_passed_pin`).
pub(crate) async fn update_target(
    target: &PageTarget,
    entry: &GameEntryV3,
    settings: &GameSettings,
) -> Result<String, Refusal> {
    let current = current_version(entry);
    if let Some(pinned) = settings
        .pinned
        .as_ref()
        .filter(|p| Some(*p) != current.as_ref())
    {
        return Ok(pinned.clone());
    }
    newest(target, channel(entry, settings).as_deref())
        .await?
        .filter(|v| Some(v) != current.as_ref())
        .ok_or_else(|| Refusal::new(409, codes::VALUE_INVALID, "No update is available."))
}

/// An accepted update that goes past the pinned version ends the pin; any other pin stays. The
/// job runs either way, so a failed write is only logged.
/// shortcut: a pin that stays then makes the next update go back to it; clear it again when the
/// job completes if that is ever seen.
pub(crate) async fn end_passed_pin(target: &PageTarget, accepted: &JobPlanParams) {
    let (Some(entry), Some(game_id), Some(version)) = (
        &target.v3,
        target.game_id.clone(),
        accepted.params.get("version").cloned(),
    ) else {
        return;
    };
    if accepted.job != "update" {
        return;
    }
    let (config, current) = (target.config.clone(), current_version(entry));
    let ended = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let passed = |s: &GameSettings| {
            s.pinned.is_some() && s.pinned == current && json!(s.pinned) != version
        };
        if passed(&mygs_runners::game_settings(&config, &game_id)?) {
            mygs_runners::update_game_settings(&config, &game_id, |s| {
                if passed(s) {
                    s.pinned = None;
                }
                Ok(())
            })?;
        }
        Ok(())
    })
    .await;
    if let Err(e) = ended.map_err(anyhow::Error::from).and_then(|r| r) {
        mygs_library::log::line("host", &format!("myhost: the version pin stays: {e:#}"));
    }
}

impl InProcessLibrary {
    /// Ask the game's extension for the newest version on its channel.
    pub(crate) async fn check_update(&self, game_id: &str) -> Result<UpdateCheck, Refusal> {
        let (target, entry) = versioned(self, game_id).await?;
        let settings = settings_of(&target).await?;
        let current = current_version(&entry);
        let available = newest(&target, channel(&entry, &settings).as_deref())
            .await?
            .filter(|v| Some(v) != current.as_ref());
        Ok(UpdateCheck {
            current,
            available,
            pinned: settings.pinned,
            automatic: settings.automatic_updates,
        })
    }

    /// Keep the game on a version its extension lists (`versions.list`), or end the
    /// pin with `None`.
    pub(crate) async fn pin_version(
        &self,
        game_id: &str,
        version: Option<String>,
    ) -> Result<(), Refusal> {
        let (target, entry) = versioned(self, game_id).await?;
        if let Some(version) = &version {
            let settings = settings_of(&target).await?;
            let _hold = target.supervisor.hold();
            let reply = target
                .supervisor
                .call(
                    "versions.list",
                    json!({"game": target.game, "channel": channel(&entry, &settings)}),
                )
                .await
                .map_err(|e| adapter_refusal(&target.ext, "versions.list", e))?;
            let listed: Vec<VersionInfo> = serde_json::from_value(reply)
                .map_err(|e| adapter_refusal(&target.ext, "versions.list", e.into()))?;
            if !listed
                .iter()
                .any(|v| v.validate().is_ok() && &v.id == version)
            {
                return Err(Refusal::new(
                    422,
                    codes::VALUE_INVALID,
                    "The extension does not list this version.",
                ));
            }
        }
        let (config, game_id) = (target.config.clone(), game_id.to_owned());
        tokio::task::spawn_blocking(move || {
            mygs_runners::update_game_settings(&config, &game_id, |s| {
                s.pinned = version;
                Ok(())
            })
        })
        .await
        .map_err(|e| storage(e.into()))?
        .map_err(storage)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(channels: &[&str], version: Option<&str>, build: Option<&str>) -> GameEntryV3 {
        serde_json::from_value(json!({
            "id": "g", "title": "G", "platform": "pc", "installed": true, "version": version,
            "channels": channels,
            "build": build.map(|v| json!({"state": "built", "version": v})),
        }))
        .unwrap()
    }

    #[test]
    fn the_channel_follows_the_owner_while_the_game_offers_it() {
        let e = entry(&["stable", "nightly"], None, None);
        let mut s = GameSettings::default();
        assert_eq!(channel(&e, &s).as_deref(), Some("stable"));
        s.channel = Some("nightly".into());
        assert_eq!(channel(&e, &s).as_deref(), Some("nightly"));
        s.channel = Some("gone".into());
        assert_eq!(channel(&e, &s).as_deref(), Some("stable"));
        assert_eq!(channel(&entry(&[], None, None), &s), None);
    }

    #[test]
    fn the_build_version_is_the_current_one() {
        assert_eq!(
            current_version(&entry(&[], Some("1.0"), Some("2.0"))).as_deref(),
            Some("2.0")
        );
        assert_eq!(
            current_version(&entry(&[], Some("1.0"), None)).as_deref(),
            Some("1.0")
        );
    }
}
