//! The save places of an installed recomp, for bringing saves over.
use super::{InProcessLibrary, Refusal, game_inputs::InstallState};
use crate::operations::progress::bring::Place;
use mygs_store_contract::codes;

impl InProcessLibrary {
    /// The places the game `game_id` keeps its saves in, as its `recomplauncher.json` names them. A
    /// recomp that still needs its setup is refused: the setup may make starter saves there.
    pub(crate) async fn recomp_saves(&self, game_id: &str) -> Result<Vec<Place>, Refusal> {
        self.ensure_loaded().await;
        let (file, install, data) = {
            let library = self.0.lock().await;
            let entry = library.entries.iter().find(|e| e.game_id == game_id);
            let ext = entry
                .and_then(|entry| Some((entry, library.extensions.get(entry.extension()?)?)))
                .and_then(|(entry, ext)| Some((entry, ext, ext.roots_override.clone()?)));
            let Some((entry, ext, (install, data))) = ext else {
                return Err(Refusal::new(
                    404,
                    codes::ITEM_UNKNOWN,
                    "This game takes no saves from a folder.",
                ));
            };
            if let Some(InstallState::NeedsInput(_) | InstallState::NotBuilt) =
                library.install_state(entry)
            {
                return Err(Refusal::new(
                    409,
                    codes::SAVES_SETUP_FIRST,
                    "Set the game up first.",
                ));
            }
            (ext.install.join("recomplauncher.json"), install, data)
        };
        let places = tokio::task::spawn_blocking(move || {
            let recomp = mygs_recomp::format::parse(&std::fs::read(file).ok()?).ok()?;
            let places = mygs_recomp::places::Places::new(&install, &data).ok()?;
            let place = |place: &mygs_recomp::format::Place| {
                let path = places.resolve_write(&place.path).ok()?;
                let root = [&install, &data]
                    .into_iter()
                    .find(|root| path.starts_with(root))?;
                Some(Place {
                    root: root.clone(),
                    path,
                })
            };
            Some(recomp.saves.iter().take(16).filter_map(place).collect())
        });
        Ok(places.await.ok().flatten().unwrap_or_default())
    }
}
