use super::*;
use crate::i18n::tr;

impl GamePage {
    pub fn pick_move_destination(&mut self, game: &Game) -> Vec<Request> {
        if self.moving_installation.is_some() || !self.caps(game).move_to {
            return vec![];
        }
        let key = game.key();
        self.moving_installation = Some(key.clone());
        vec![request(
            Then::MoveInstallation(key),
            "app.pick-file",
            json!({"mode":"folder"}),
        )]
    }

    pub fn move_destination(
        &mut self,
        key: &str,
        game: Option<&Game>,
        result: Result<Value, Value>,
    ) -> Vec<Request> {
        if self.moving_installation.as_deref() != Some(key) {
            return vec![];
        }
        self.moving_installation = None;
        let reply = match result {
            Ok(reply) if reply["ok"] != false => reply,
            _ => {
                self.notify(tr("Could not choose the destination folder"), true);
                return vec![];
            }
        };
        let Some(location) = reply["path"].as_str().filter(|v| !v.is_empty()) else {
            return vec![];
        };
        let Some(game) = game.filter(|g| g.key() == key && self.caps(g).move_to) else {
            return vec![];
        };
        let (Some(store), Some(id)) = (self.store_of(game), store_game_id(game)) else {
            self.notify(tr("Refresh the library, then try again."), true);
            return vec![];
        };
        vec![request(
            Then::Queued(game.title.clone(), "move".into()),
            "store.move",
            json!({"store":store["identity"]["id"],"game":id,"hostId":"local","location":location}),
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_uses_selected_folder_for_the_original_eligible_copy() {
        let mut page = GamePage {
            stores: vec![
                json!({"identity":{"id":"test","source":"test"},"source":"test","capabilities":{"supported":["move"]}}),
            ],
            ..Default::default()
        };
        let game = Game {
            id: "game".into(),
            host_id: "local".into(),
            title: "Test".into(),
            source: "test".into(),
            online: true,
            raw: json!({"source_id":"store-game","installed":true,"install_capabilities":["move"]}),
        };
        let key = game.key();
        let pick = page.pick_move_destination(&game);
        assert_eq!(pick[0].op, "app.pick-file");
        assert_eq!(pick[0].payload["mode"], "folder");
        assert!(page.pick_move_destination(&game).is_empty());
        assert!(
            page.move_destination(&key, Some(&game), Ok(json!({"path":null})))
                .is_empty()
        );
        page.pick_move_destination(&game);
        let move_job = page.move_destination(&key, Some(&game), Ok(json!({"path":"/new/library"})));
        assert_eq!(move_job[0].op, "store.move");
        assert_eq!(move_job[0].payload["game"], "store-game");
        assert_eq!(move_job[0].payload["location"], "/new/library");
        assert!(
            page.move_destination(&key, Some(&game), Ok(json!({"path":"/other"})))
                .is_empty()
        );
    }
}
