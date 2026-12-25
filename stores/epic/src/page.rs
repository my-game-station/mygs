//! Epic settings and launch choices. Describing them reads cached host facts only.
use crate::contract::{EpicStore, store_error, update_pending};
use crate::{PLAY_OFFLINE, UPDATE_AND_PLAY, files, language::language_labels, language_name};
use mygs_page::{Choice, Description, Surface, Tab};
use mygs_store_contract::StoreResult;
use mygs_store_contract::page::{button, info, section, setting};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn describe(store: &EpicStore, game: Option<&str>) -> StoreResult<Description> {
    let Some(app) = game else {
        return Ok(Description {
            sections: vec![section(
                "epic.tool",
                Surface::Panel,
                None,
                Some("Legendary"),
                vec![button("legendary.check", "Check Legendary", None, false)],
            )],
            ..Description::default()
        });
    };
    let game = store.game(app)?;
    let root = store.service().root();
    let options: Vec<_> = language_labels()
        .map(|(name, label)| Choice {
            value: name.into(),
            label: label.into(),
            ..Default::default()
        })
        .collect();
    let mut items: Vec<_> = setting("language", true, Some(options.clone()))
        .into_iter()
        .collect();
    if game.installed {
        let installed =
            files::read_json::<BTreeMap<String, Value>>(&root.join("legendary/installed.json"))
                .map_err(store_error)?
                .unwrap_or_default();
        if let Some(language) = installed
            .get(app)
            .and_then(|game| game["language"].as_str())
            && let Some(option) = options
                .iter()
                .find(|option| option.value == language_name(language).unwrap_or(language))
        {
            items.push(info(
                "language.installed",
                "Installed language",
                &option.label,
            ));
        }
    }
    let mut sections = vec![section(
        "epic.language",
        Surface::Panel,
        Some(Tab::Source),
        Some("Language"),
        items,
    )];
    let mut menu = Vec::new();
    if game.installed && !store.pending_uninstall(app) {
        if update_pending(&game) {
            menu.push(button(UPDATE_AND_PLAY, "Update and play", None, true));
        }
        if game.can_run_offline {
            menu.push(button(PLAY_OFFLINE, "Play offline", None, true));
        }
        // This is the same Windows Cloud declaration used before launch. The remote
        // comparison (and conflict checks) belongs to launch preparation.
        if game.platform == "Windows" && crate::has_cloud_saves(root, app) {
            for (id, label, confirm) in [
                ("cloud-retry", "Retry Cloud", None),
                ("cloud-local", "Play without Cloud", None),
                (
                    "cloud-use-local",
                    "Use local progress",
                    Some("Replace Cloud progress with this host's progress?"),
                ),
                (
                    "cloud-use-remote",
                    "Use Cloud progress",
                    Some("Replace this host's progress with Cloud progress?"),
                ),
            ] {
                menu.push(button(id, label, confirm, true));
            }
        }
    }
    if !menu.is_empty() {
        sections.push(section("epic.menu", Surface::Menu, None, None, menu));
    }
    Ok(Description {
        sections,
        ..Description::default()
    })
}
