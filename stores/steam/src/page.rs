//! Steam's source-form settings, installation facts and owner actions.
use crate::contract::{ROUTE_CLIENT, ROUTE_STANDALONE, SteamStore, store_error};
use crate::installation::{self, Manager};
use crate::policy::{self, Backend, Official};
use crate::{OwnedGame, capabilities, content};
use mygs_page::{Choice, Description, Item, Kind, Row, Scope, Section, Surface, Tab, validate};
use mygs_store_contract::page::{button, info, item, section, setting};
use mygs_store_contract::{CloudState, StoreResult, codes};
use serde_json::{Value, json};

pub(super) fn describe(store: &SteamStore, game: Option<&str>) -> StoreResult<Description> {
    let language_catalog = content::view(store.root()).map_err(|err| store_error(&err))?;
    let languages: Vec<Choice> = language_catalog["languages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|language| {
            Some(Choice {
                value: language["id"].as_str()?.into(),
                label: language["label"].as_str()?.into(),
                ..Default::default()
            })
        })
        .collect();
    let sections = if let Some(game) = game {
        let owned = store.owned(game)?;
        let mut sections = Vec::new();
        if let Some(copies) = installations(store, &owned)? {
            sections.push(copies);
        }
        let content =
            content::game_view(store.root(), &owned.app_id).map_err(|err| store_error(&err))?;
        sections.push(language_section(Some(&content), languages));
        let evidence = capabilities::game_view(store.root(), &owned.app_id)
            .map_err(|err| store_error(&err))?;
        let compatibility =
            capabilities::view(store.root(), &owned.app_id).map_err(|err| store_error(&err))?;
        let mut settings: Vec<_> = setting("steam.launch_mode", true, None)
            .into_iter()
            .collect();
        for (key, label) in [
            ("launch", "Standalone play"),
            ("cloud", "Steam Cloud"),
            ("online", "Online play"),
            ("antiCheat", "Anti-cheat"),
        ] {
            let state = match compatibility[key].as_str() {
                Some("working") => "Works",
                Some("unsupported") => "Doesn't work",
                _ => "Unchecked",
            };
            settings.push(info(
                &format!("steam.compatibility.{}", key.to_ascii_lowercase()),
                label,
                state,
            ));
        }
        sections.push(section(
            "steam.compatibility",
            Surface::Panel,
            Some(Tab::Source),
            Some("Compatibility"),
            settings,
        ));

        let menu = game_menu(store, &owned, evidence.last_route.as_deref())?;
        if !menu.is_empty() {
            sections.push(section("steam.menu", Surface::Menu, None, None, menu));
        }
        sections
    } else {
        vec![language_section(None, languages), runtime(store)]
    };
    Ok(Description {
        sections,
        ..Description::default()
    })
}

fn installations(store: &SteamStore, game: &OwnedGame) -> StoreResult<Option<Section>> {
    let app = &game.app_id;
    let copies = store.installations(app);
    let mut rows = Vec::new();
    let mut options = Vec::new();
    for (index, copy) in copies.iter().enumerate() {
        let manager = match copy.manager {
            Manager::Mygs => "MyGS",
            Manager::Steam => "Steam",
        };
        let platform = match copy.platform.as_deref() {
            Some("linux") => "Linux",
            Some("windows") => "Windows",
            Some("macos" | "mac") => "macOS",
            _ => "Installed",
        };
        let label = format!("{manager} copy {}", index + 1);
        options.push(Choice {
            value: copy.id.clone(),
            label: format!("{label} · {platform}"),
            ..Default::default()
        });
        rows.push(Row {
            id: Some(copy.id.clone()),
            label,
            value: platform.into(),
        });
    }
    let mut items = Vec::new();
    if !options.is_empty() {
        items.push(item(
            "installations.copies",
            "Installed copies",
            Kind::Rows { rows, folder: None },
        ));
        let selected = installation::preferred_installation(store.root(), app)
            .map_err(|err| store_error(&err))?
            .filter(|id| options.iter().any(|option| &option.value == id));
        let mut choice = item(
            "installations.selected",
            "Play from",
            Kind::Choice {
                options,
                presentation: None,
            },
        );
        choice.scope = Some(Scope::Game);
        choice.default = json!(selected);
        items.push(choice);
    }
    if let Some(recovery) =
        installation::import_recovery(store.root(), app).map_err(|err| store_error(&err))?
    {
        items.push(info(
            "import.status",
            "Unfinished import",
            if recovery.restart_allowed {
                "Copying"
            } else {
                "Finishing"
            },
        ));
        if !game.installed {
            items.push(button("store.import", "Resume import", None, false));
        }
        if recovery.restart_allowed {
            let mut discard = button(
                "import.discard",
                "Discard import",
                Some("Discard the unfinished import?"),
                false,
            );
            if let Kind::Button { danger, .. } = &mut discard.kind {
                *danger = true;
            }
            items.push(discard);
        }
    }
    Ok((!items.is_empty()).then(|| {
        section(
            "steam.installations",
            Surface::Panel,
            Some(Tab::Maintenance),
            Some("Installations"),
            items,
        )
    }))
}

fn language_section(game: Option<&Value>, mut options: Vec<Choice>) -> Section {
    let installed = game.and_then(|content| content["installedLanguage"].as_str());
    let installed_label = installed
        .and_then(|id| options.iter().find(|o| o.value == id))
        .map(|o| o.label.clone());
    if let Some(available) = game
        .and_then(|content| content["availableLanguages"].as_array())
        .filter(|languages| !languages.is_empty())
    {
        options.retain(|o| available.iter().any(|lang| lang.as_str() == Some(&o.value)));
    }
    let mut items: Vec<_> = setting("language", game.is_some(), Some(options))
        .into_iter()
        .collect();
    if let Some(label) = installed_label {
        items.push(info("language.installed", "Installed language", &label));
    }
    if game.is_some_and(|content| content["requiresDownload"] == true) {
        items.push(info(
            "language.download",
            "Language files",
            "Update to download",
        ));
    }
    // The Steam catalog always has supported choices. A game with only unrecognized
    // language ids has no usable choice, but can still report its installed language.
    if items.is_empty() {
        items.push(info("language.status", "Game language", "Unavailable"));
    }
    section(
        "steam.language",
        Surface::Panel,
        game.map(|_| Tab::Source),
        Some("Language"),
        items,
    )
}

fn game_menu(
    store: &SteamStore,
    game: &OwnedGame,
    last_route: Option<&str>,
) -> StoreResult<Vec<Item>> {
    let mut items = Vec::new();
    let Some(launch) = store.launch_facts(game)? else {
        return Ok(items);
    };
    let official = launch.facts.official != Official::NotInstalled;
    let route = policy::route(&launch.facts)
        .ok()
        .map(policy::Route::backend);
    if official && route != Some(Backend::Standalone) {
        items.push(button("open-client", "Manage in Steam", None, false));
    }
    if last_route == Some(capabilities::STANDALONE) {
        items.push(button(
            "route.report",
            "Didn't work right",
            Some("Play this game through Steam from now on?"),
            false,
        ));
    }
    if official {
        items.push(button("steam-client", "Play through Steam", None, true));
    }
    let standalone = store.blockers(Some(&launch), ROUTE_STANDALONE).is_empty();
    if standalone {
        items.push(button("standalone", "Play standalone", None, true));
    }
    let default_cloud_route = match route {
        Some(Backend::Standalone) => standalone,
        Some(Backend::Hybrid) => {
            !launch.client_owns_progress() && store.blockers(Some(&launch), ROUTE_CLIENT).is_empty()
        }
        None => false,
    };
    if !default_cloud_route && !standalone {
        return Ok(items);
    }

    // A page read only knows the journal. Launch preparation checks the live saves.
    let conflict = match store.cloud_state(&game.app_id) {
        Ok(CloudState::Conflict {
            other_account: None,
            ..
        }) => true,
        Ok(CloudState::LocalNewer) => false,
        Err(error) if error.code == codes::CLOUD_UNAVAILABLE => false,
        _ => return Ok(items),
    };
    let actions = if conflict {
        [
            (
                "cloud-use-local",
                "Use local progress",
                "Use local progress in standalone",
                Some("Replace Cloud progress with this host's progress?"),
            ),
            (
                "cloud-use-remote",
                "Use Cloud progress",
                "Use Cloud progress in standalone",
                Some("Replace this host's progress with Cloud progress?"),
            ),
        ]
    } else {
        [
            (
                "cloud-retry",
                "Retry Cloud",
                "Retry Cloud in standalone",
                None,
            ),
            (
                "cloud-local",
                "Play without Cloud",
                "Play standalone without Cloud",
                None,
            ),
        ]
    };
    for (id, label, standalone_label, confirm) in actions {
        if default_cloud_route {
            items.push(button(id, label, confirm, true));
        }
        if standalone {
            items.push(button(
                &format!("standalone-{id}"),
                standalone_label,
                confirm,
                true,
            ));
        }
    }
    Ok(items)
}

fn runtime(store: &SteamStore) -> Section {
    let status = store
        .facts
        .runtime_tools
        .as_ref()
        .map(|tools| store.block(tools.page_status()));
    let mut items = Vec::new();
    let state = status.as_ref().and_then(|status| status["state"].as_str());
    let job = status
        .as_ref()
        .and_then(|status| status["job"]["state"].as_str())
        .filter(|state| matches!(*state, "queued" | "running" | "paused"));
    let label = match (state, job) {
        (_, Some("paused")) => "Paused",
        (_, Some(_)) => "Setting up",
        (Some("ready"), _) => "Ready",
        (Some(_), _) => "Setup required",
        _ => "Unavailable",
    };
    let message = status
        .as_ref()
        .and_then(|status| {
            status["job"]["message"]
                .as_str()
                .or_else(|| status["message"].as_str())
        })
        .filter(|message| validate::short_line(message, 200));
    items.push(info(
        "runtime.status",
        "Standalone Steam support",
        message.unwrap_or(label),
    ));
    match job {
        Some(state) => {
            let (id, label) = if state == "paused" {
                ("runtime.resume", "Resume Steam support setup")
            } else {
                ("runtime.pause", "Pause Steam support setup")
            };
            items.push(button(id, label, None, false));
            items.push(button(
                "runtime.cancel",
                "Cancel Steam support setup",
                Some("Cancel the Steam support download?"),
                false,
            ));
        }
        None if state.is_some_and(|state| state != "ready")
            && status
                .as_ref()
                .is_some_and(|status| status["helperAvailable"] != false) =>
        {
            items.push(button("runtime.setup", "Set up Steam support", None, false));
        }
        None => {}
    }
    section(
        "steam.tool",
        Surface::Panel,
        None,
        Some("Standalone Steam support"),
        items,
    )
}
