//! The host's own sections on a protocol 3 game's page, in the page vocabulary so
//! every client draws them like the extension's: the Mods tab (the orderable mod list and the
//! profiles), Version on Maintenance (channel, pinned version, roll back, Rebuild and Clean),
//! and the first missing input on the hero. Their ids start with [`PREFIX`], which the
//! extension's own items cannot use on such a page; Rebuild and Clean are the host's job
//! buttons (`page.job`, `game_builds::HOST_ACTIONS`). Writes and presses are the owner's.
use super::game_inputs::first_missing;
use super::game_profiles::{self, Change, Profiles};
use super::page::item_unknown;
use super::page_jobs::disabled;
use super::{InProcessLibrary, PageTarget, PageWrite, Refusal, Viewer};
use mygs_extension::protocol3::{InputSpec, ModChoice, ModInfo, VersionInfo};
use mygs_page::{Description, Item, Section};
use mygs_runners::GameSettings;
use mygs_store_contract::codes;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) const PREFIX: &str = "mygs.";

fn owner_only() -> Refusal {
    Refusal::new(
        403,
        codes::OWNER_ONLY,
        "Only the host's owner can change this.",
    )
}

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::new(422, codes::VALUE_INVALID, message)
}

fn storage(e: anyhow::Error) -> Refusal {
    mygs_library::log::line("host", &format!("myhost: game settings: {e:#}"));
    Refusal::new(500, codes::STORAGE, "The game's settings cannot be used.")
}

fn log(target: &PageTarget, what: &str, r: &Refusal) {
    mygs_library::log::line(
        "host",
        &format!(
            "myhost: extension {}: {what} left off the page ({})",
            target.ext, r.code
        ),
    );
}

/// A section from its JSON form; the shapes are fixed here, only texts come from the adapter.
fn section(v: Value) -> Option<Section> {
    serde_json::from_value(v).ok()
}

async fn settings_of(t: &PageTarget) -> Result<(GameSettings, Option<InputSpec>), Refusal> {
    let (config, game_id) = (t.config.clone(), t.game_id.clone().unwrap_or_default());
    let entry = t.v3.clone();
    tokio::task::spawn_blocking(move || {
        let settings = mygs_runners::game_settings(&config, &game_id)?;
        let missing = entry
            .as_ref()
            .and_then(|entry| first_missing(entry, &settings))
            .cloned();
        Ok((settings, missing))
    })
    .await
    .map_err(|e| storage(e.into()))?
    .map_err(storage)
}

async fn change_settings(
    t: &PageTarget,
    change: impl FnOnce(&mut GameSettings) -> anyhow::Result<()> + Send + 'static,
) -> Result<GameSettings, Refusal> {
    let (config, game_id) = (t.config.clone(), t.game_id.clone().unwrap_or_default());
    tokio::task::spawn_blocking(move || {
        mygs_runners::update_game_settings(&config, &game_id, change)
    })
    .await
    .map_err(|e| storage(e.into()))?
    .map_err(storage)
}

fn mods_section(profiles: &Profiles, mods: &[ModInfo]) -> Option<Section> {
    let active = profiles.active();
    let entries: Vec<Value> = active
        .mods
        .iter()
        .filter_map(|c| mods.iter().find(|m| m.id == c.id))
        .map(|m| {
            let description = match &m.version {
                Some(v) => format!("{}, version {v}", m.source),
                None => m.source.clone(),
            };
            json!({"id": m.id, "label": m.title.chars().take(80).collect::<String>(),
                "description": description})
        })
        .collect();
    let on: Vec<&str> = active
        .mods
        .iter()
        .filter(|c| c.on)
        .map(|c| c.id.as_str())
        .collect();
    let options: Vec<Value> = profiles
        .profiles
        .iter()
        .map(|p| json!({"value": p.id, "label": p.name}))
        .collect();
    let last = (profiles.profiles.len() == 1).then_some("A game keeps at least one profile.");
    section(
        json!({"id": "mygs.mods", "surface": "panel", "tab": "mods", "title": "Mods",
        "items": [
            {"id": "mygs.mods", "kind": "toggle_list", "label": "Mods", "orderable": true,
             "entries": entries, "scope": "game", "value": on, "from": "game"},
            {"id": "mygs.profile", "kind": "choice", "label": "Profile", "options": options,
             "scope": "game", "value": active.id, "from": "game"},
            {"id": "mygs.profile.name", "kind": "text", "label": "Profile name", "max_len": 40,
             "scope": "game", "value": active.name, "from": "game"},
            {"id": "mygs.profile.new", "kind": "button", "label": "New profile"},
            {"id": "mygs.profile.delete", "kind": "button", "label": "Delete profile",
             "confirm": "Delete this profile?", "danger": true, "disabled_reason": last}
        ]}),
    )
}

/// `versions.list {game, channel}`.
async fn versions(t: &PageTarget, channel: Option<&str>) -> Result<Vec<VersionInfo>, Refusal> {
    let _hold = t.supervisor.hold();
    let reply = t
        .supervisor
        .call("versions.list", json!({"game": t.game, "channel": channel}))
        .await
        .map_err(|e| super::page::adapter_refusal(&t.ext, "versions.list", e))?;
    let listed: Vec<VersionInfo> = serde_json::from_value(reply)
        .map_err(|e| super::page::adapter_refusal(&t.ext, "versions.list", e.into()))?;
    Ok(listed
        .into_iter()
        .filter(|v| v.validate().is_ok())
        .collect())
}

impl InProcessLibrary {
    /// Add the host's sections to a protocol 3 game's page. A part whose data cannot be read is
    /// left off (logged); the page itself is still served.
    pub(super) async fn add_host_sections(&self, t: &PageTarget, page: &mut Description) {
        let Some(entry) = &t.v3 else {
            return;
        };
        page.sections.retain(|s| !s.id.starts_with(PREFIX));
        for s in &mut page.sections {
            s.items.retain(|i| !i.id.starts_with(PREFIX));
        }
        let (settings, missing) = match settings_of(t).await {
            Ok(result) => result,
            Err(r) => return log(t, "the host sections", &r),
        };
        if let Some(input) = missing {
            let pick = if input.kind == "file" {
                "file"
            } else {
                "folder"
            };
            page.sections
                .extend(section(json!({"id": "mygs.input", "surface": "hero",
                "items": [{"id": "mygs.input", "kind": "path", "label": input.label,
                    "pick": pick, "scope": "game"}]})));
        }
        if entry.mods {
            match game_profiles::profiles(t, None).await {
                Ok((profiles, mods)) => page.sections.extend(mods_section(&profiles, &mods)),
                Err(r) => log(t, "the mods", &r),
            }
        }
        let mut items = Vec::new();
        if !entry.channels.is_empty() {
            let channel = super::game_versions::channel(entry, &settings);
            let options: Vec<Value> = entry
                .channels
                .iter()
                .map(|c| json!({"value": c, "label": c}))
                .collect();
            items.push(
                json!({"id": "mygs.channel", "kind": "choice", "label": "Channel",
                "options": options, "scope": "game", "value": channel, "from": "game"}),
            );
            match versions(t, channel.as_deref()).await {
                Ok(listed) => {
                    let options: Vec<Value> = std::iter::once(json!({"value": "",
                        "label": format!("Follow {}", channel.as_deref().unwrap_or("channel"))}))
                    .chain(
                        listed
                            .iter()
                            .map(|v| json!({"value": v.id, "label": v.name})),
                    )
                    .collect();
                    items.push(
                        json!({"id": "mygs.version", "kind": "choice", "label": "Version",
                        "options": options, "scope": "game",
                        "value": settings.pinned.clone().unwrap_or_default(), "from": "game"}),
                    );
                }
                Err(r) => log(t, "the versions", &r),
            }
        }
        if let Some(previous) = settings.builds.as_ref().and_then(|b| b.previous.as_ref()) {
            items.push(json!({"id": "mygs.rollback", "kind": "button",
                "label": format!("Roll back to {}", super::game_builds::version_of(previous)),
                "confirm": "Go back to the earlier build?"}));
        }
        if entry
            .build
            .as_ref()
            .is_some_and(|b| b.state != "not_needed")
        {
            for (id, label, extra) in [
                ("rebuild", "Rebuild", json!({})),
                (
                    "clean",
                    "Clean",
                    json!({"confirm": "Remove the built game?", "danger": true}),
                ),
            ] {
                // The extension's own button of that name stays the one shown.
                if mygs_page::validate::find(page, id).is_none() {
                    let mut item = json!({"id": id, "kind": "button", "label": label, "job": true});
                    item.as_object_mut()
                        .unwrap()
                        .extend(extra.as_object().unwrap().clone());
                    items.push(item);
                }
            }
        }
        if !items.is_empty() {
            page.sections
                .extend(section(json!({"id": "mygs.versions", "surface": "panel",
                "tab": "maintenance", "title": "Version", "items": items})));
        }
    }

    /// `page.set` of a host section (sheet 3.3: the section's served revision must match).
    pub(super) async fn host_set(
        &self,
        t: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        write: PageWrite,
        running: Option<&str>,
    ) -> Result<Description, Refusal> {
        if viewer.paired {
            return Err(owner_only());
        }
        if t.disabled {
            return Err(disabled());
        }
        if running.is_some() && running == t.game_id.as_deref() {
            return Err(Refusal::new(
                409,
                codes::GAME_RUNNING,
                "The game is running; settings change after it closes.",
            ));
        }
        let game_id = t.game_id.clone().ok_or_else(item_unknown)?;
        let mut reload = false;
        {
            let _write = t.write.clone().lock_owned().await;
            let page = self.served(t, viewer, clients, None).await?;
            let section = page
                .sections
                .iter()
                .find(|s| s.id == write.section)
                .ok_or_else(item_unknown)?;
            if section.revision != write.revision {
                return Err(Refusal::new(
                    409,
                    codes::PAGE_STALE,
                    "The page section changed since it was read; read it again.",
                ));
            }
            for (key, value) in write.values {
                let item: &Item = section
                    .items
                    .iter()
                    .find(|i| i.id == key && mygs_page::validate::is_value(&i.kind))
                    .ok_or_else(item_unknown)?;
                let value = mygs_page::value::coerce(item, &value)
                    .ok_or_else(|| invalid(format!("Invalid value for {key}.")))?;
                let text = value.as_str().unwrap_or_default().to_owned();
                match key.as_str() {
                    "mygs.mods" => {
                        let on = value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(|id| ModChoice {
                                id: id.into(),
                                on: true,
                            })
                            .collect();
                        game_profiles::profiles(t, Some(Change::Mods(on))).await?;
                    }
                    "mygs.profile" => {
                        game_profiles::profiles(t, Some(Change::Select(text))).await?;
                    }
                    "mygs.profile.name" => {
                        let (profiles, _) = game_profiles::profiles(t, None).await?;
                        let id = profiles.active;
                        game_profiles::profiles(t, Some(Change::Rename { id, name: text })).await?;
                    }
                    "mygs.channel" => {
                        change_settings(t, move |s| {
                            s.channel = Some(text);
                            Ok(())
                        })
                        .await?;
                    }
                    "mygs.version" => {
                        self.pin_version(&game_id, Some(text).filter(|v| !v.is_empty()))
                            .await?;
                    }
                    "mygs.input" => {
                        let (_, missing) = settings_of(t).await?;
                        let input = missing.ok_or_else(item_unknown)?;
                        let state = self
                            .set_game_input(&game_id, &input.id, PathBuf::from(&text))
                            .await?;
                        if !matches!(state.state.as_str(), "ok" | "unsupported") {
                            return Err(invalid(
                                state
                                    .message
                                    .unwrap_or_else(|| "This does not fit the game.".into()),
                            ));
                        }
                        reload = true;
                    }
                    _ => return Err(item_unknown()),
                }
            }
        }
        if reload {
            self.reload_because("game-input").await;
        }
        self.served(t, viewer, clients, None).await
    }

    /// `page.run` of a host button.
    pub(super) async fn host_run(
        &self,
        t: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        item: &str,
    ) -> Result<(Option<String>, Description), Refusal> {
        if viewer.paired {
            return Err(owner_only());
        }
        if t.disabled {
            return Err(disabled());
        }
        {
            let _write = t.write.clone().lock_owned().await;
            match item {
                "mygs.profile.new" | "mygs.profile.delete" => {
                    let (profiles, _) = game_profiles::profiles(t, None).await?;
                    let change = if item == "mygs.profile.new" {
                        let name = (profiles.profiles.len() + 1..)
                            .map(|n| format!("Profile {n}"))
                            .find(|name| profiles.profiles.iter().all(|p| &p.name != name))
                            .unwrap_or_default();
                        Change::Create {
                            name,
                            copy_of: Some(profiles.active),
                        }
                    } else {
                        Change::Delete(profiles.active)
                    };
                    game_profiles::profiles(t, Some(change)).await?;
                }
                "mygs.rollback" => {
                    let now = super::game_builds::unix_now();
                    let (settings, _) = settings_of(t).await?;
                    if !settings
                        .builds
                        .as_ref()
                        .is_some_and(|b| b.previous.is_some())
                    {
                        return Err(item_unknown());
                    }
                    change_settings(t, move |s| {
                        if let Some(record) = s.builds.as_mut() {
                            super::game_builds::roll_back(record, now);
                        }
                        Ok(())
                    })
                    .await?;
                    // The page describes the build that was left.
                    if let Some(e) = self.0.lock().await.extensions.get_mut(&t.ext) {
                        super::drop_cached_page(e, t.game.as_deref());
                    }
                }
                _ => return Err(item_unknown()),
            }
        }
        Ok((None, self.served(t, viewer, clients, None).await?))
    }
}
