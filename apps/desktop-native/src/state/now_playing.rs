//! Now playing for the whole group: the host's latest `play.watch` snapshot.
//! Once a snapshot arrived it decides every game's `running` and the device that shows it;
//! before that (an older host) the library's own `running` and the roster stay in charge.
//! No iced types.
use super::titles::Game;
use serde_json::{Value, json};

/// One game playing somewhere in the group.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub host_id: String,
    pub game_id: String,
    /// The device whose screen shows the game; never empty.
    pub device: String,
    /// That screen is this device.
    pub yours: bool,
    /// `starting` or `playing`.
    pub state: String,
}

#[derive(Clone, Debug, Default)]
pub struct NowPlaying {
    /// A snapshot arrived: it is the only source of what is playing.
    pub known: bool,
    pub entries: Vec<Entry>,
}

/// The mark a snapshot leaves on a listed game's `raw`, read by the game page.
const MARK: &str = "playingOn";

impl NowPlaying {
    /// A full snapshot `{"playing": [...]}` replaces the last one; anything else is ignored.
    pub fn apply(&mut self, snapshot: &Value) {
        let Some(list) = snapshot["playing"].as_array() else {
            return;
        };
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        self.known = true;
        self.entries = list
            .iter()
            .filter(|e| e["hostId"].is_string() && e["gameId"].is_string())
            .map(|e| Entry {
                host_id: text(&e["hostId"]),
                game_id: text(&e["gameId"]),
                device: text(&e["device"]),
                yours: e["yours"] == true,
                state: text(&e["state"]),
            })
            .collect();
    }

    pub fn lookup(&self, host_id: &str, game_id: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|e| e.host_id == host_id && e.game_id == game_id)
    }

    /// The games already carry what this snapshot says, so nothing needs writing.
    pub fn marked(&self, games: &[Game]) -> bool {
        !self.known
            || games.iter().all(|game| {
                let entry = self.lookup(&game.host_id, &game.id);
                game.raw["running"] == entry.is_some()
                    && on(game) == entry.map(|e| (e.device.as_str(), e.yours))
            })
    }

    /// Every game is running exactly when the snapshot lists it, and carries its screen.
    pub fn mark(&self, games: &mut [Game]) {
        if !self.known {
            return;
        }
        for game in games {
            let entry = self.lookup(&game.host_id, &game.id);
            game.raw["running"] = Value::Bool(entry.is_some());
            if let Some(raw) = game.raw.as_object_mut() {
                match entry {
                    Some(e) => {
                        raw.insert(MARK.into(), json!({"device": e.device, "yours": e.yours}))
                    }
                    None => raw.remove(MARK),
                };
            }
        }
    }
}

/// The device showing a game and whether it is this one, when a snapshot lists the game.
pub fn on(game: &Game) -> Option<(&str, bool)> {
    let mark = game.raw.get(MARK)?;
    Some((mark["device"].as_str()?, mark["yours"] == true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(host: &str, id: &str, raw: Value) -> Game {
        let mut raw = raw;
        raw["id"] = json!(id);
        Game {
            id: id.into(),
            host_id: host.into(),
            title: id.into(),
            source: "steam".into(),
            online: true,
            raw,
        }
    }

    fn snapshot() -> Value {
        json!({"playing": [
            {"hostId": "den", "gameId": "hades", "device": "Pixel 9", "deviceId": "p9",
             "yours": false, "state": "playing"},
            {"hostId": "local", "gameId": "celeste", "device": "GamingPc", "deviceId": "hp",
             "yours": true, "state": "starting"},
            {"hostId": "local", "device": "broken"}
        ]})
    }

    #[test]
    fn a_snapshot_is_known_and_looked_up_by_host_and_game() {
        let mut now = NowPlaying::default();
        assert!(!now.known);
        now.apply(&json!({"other": 1}));
        assert!(!now.known, "not a snapshot");
        now.apply(&snapshot());
        assert!(now.known);
        assert_eq!(now.entries.len(), 2, "an entry without ids is dropped");
        let hades = now.lookup("den", "hades").unwrap();
        assert_eq!((hades.device.as_str(), hades.yours), ("Pixel 9", false));
        assert_eq!(hades.state, "playing");
        assert!(
            now.lookup("local", "hades").is_none(),
            "the host is part of the key"
        );
        assert_eq!(now.lookup("local", "celeste").unwrap().state, "starting");
        now.apply(&json!({"playing": []}));
        assert!(
            now.known && now.entries.is_empty(),
            "an empty list replaces it"
        );
    }

    #[test]
    fn marking_sets_running_for_every_game_only_once_known() {
        let mut games = vec![
            game("den", "hades", json!({"running": false})),
            game("local", "celeste", json!({})),
            game("local", "portal", json!({"running": true})),
        ];
        let mut now = NowPlaying::default();
        now.mark(&mut games);
        assert!(games[2].running(), "before any snapshot nothing changes");
        assert!(on(&games[0]).is_none());

        now.apply(&snapshot());
        now.mark(&mut games);
        assert!(games[0].running() && games[1].running() && !games[2].running());
        assert_eq!(on(&games[0]), Some(("Pixel 9", false)));
        assert_eq!(on(&games[1]), Some(("GamingPc", true)));
        assert_eq!(on(&games[2]), None);

        now.apply(&json!({"playing": []}));
        now.mark(&mut games);
        assert!(games.iter().all(|g| !g.running() && on(g).is_none()));
    }
}
