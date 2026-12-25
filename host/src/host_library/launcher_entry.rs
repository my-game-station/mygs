//! A store extension's launcher (its store's own client), opened as a session from the launch
//! button on the extension's page. It is not a game: never in the catalogue or the play record.
use super::launch::LaunchTarget;
use super::page::PageOf;
use super::{Art, Entry, HostLibrary};
use crate::resolver::{LaunchRequest, ResolveError};
use anyhow::{Result, ensure};
use mygs_library::{LibraryGame, sha256_hex};

/// The game id that opens extension `ext`'s launcher: a valid id no catalogue game has.
pub fn launcher_game_id(ext: &str) -> String {
    sha256_hex(&format!("mygs:launcher:{ext}"))
}

impl HostLibrary {
    /// The store-role extension, enabled or disabled, whose launcher id `game` is.
    pub fn launcher_ext(&self, game: &str) -> Option<&str> {
        self.extensions
            .iter()
            .find(|(id, e)| e.roles.iter().any(|r| r == "store") && launcher_game_id(id) == game)
            .map(|(id, _)| id.as_str())
    }

    /// The launcher session of `game` as a library entry: the extension's name, its id as the
    /// source and no source id, so `launch.plan` is asked with `game: ""`.
    pub(crate) fn launcher_entry(&self, game: &str) -> Option<Entry> {
        let ext = self.launcher_ext(game)?;
        Some(Entry {
            game: LibraryGame {
                id: game.to_owned(),
                source: ext.to_owned(),
                source_id: String::new(),
                name: self.extensions[ext].meta.name.clone(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: game.to_owned(),
            ps5: None,
            art: Art::None,
        })
    }

    /// The launch of a launcher session: both pages are the extension's, the variant (the
    /// launch button) is required, and no game location is a root.
    pub(super) fn launcher_target(
        &self,
        entry: Entry,
        request: &LaunchRequest<'_>,
    ) -> Result<LaunchTarget> {
        ensure!(
            request.launch_action.is_some() && request.runtime_runner_id.is_none(),
            ResolveError::LaunchAction
        );
        if !request.local
            && request
                .launch_action
                .is_some_and(crate::launch_resolver::owner_route_action)
        {
            return Err(super::launch::OwnerOnly.into());
        }
        let ext = &self.extensions[&entry.game.source];
        ensure!(ext.available, "extension-unavailable");
        let page = || {
            self.page_target(PageOf::Extension(&entry.game.source))
                .map_err(|r| anyhow::anyhow!(r.code))
        };
        let pages = Box::new((page()?, page()?));
        let mut roots = ext.roots.clone();
        roots.games.clear();
        Ok(LaunchTarget::Extension {
            supervisor: ext.supervisor.clone(),
            entry: Box::new(entry),
            roots,
            recomp_folders: None,
            pages,
        })
    }
}
