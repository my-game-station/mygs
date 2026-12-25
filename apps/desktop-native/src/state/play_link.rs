//! A direct-launch link MyGS was opened with (`mygs://play`, the desktop shortcuts): it plays
//! the named game on the named member once the library lists that copy. No iced types.
use crate::state::titles::Game;
use mygs_library::launch_link::LaunchLink;
use std::time::Duration;

/// A link waits this long for its game to appear in the library, then it is dropped.
const WAIT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    link: LaunchLink,
    since: Duration,
}

impl Pending {
    /// `uri` as a second start forwards it; anything that is not a play link is `None`.
    pub fn new(uri: &str, now: Duration) -> Option<Pending> {
        Some(Pending {
            link: LaunchLink::parse(uri)?,
            since: now,
        })
    }

    /// The library key of the copy to play once the library lists it (`Some` ends the wait),
    /// or `Err` once the wait ran out.
    pub fn target(&self, games: &[Game], now: Duration) -> Result<Option<String>, ()> {
        let found = games
            .iter()
            .find(|g| g.host_id == self.link.host && g.id == self.link.game)
            .map(Game::key);
        match found {
            Some(key) => Ok(Some(key)),
            None if now.saturating_sub(self.since) >= WAIT => Err(()),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::titles::tests::game;
    use serde_json::json;

    #[test]
    fn a_link_plays_its_copy_once_listed_and_gives_up_after_a_minute() {
        let id = "a".repeat(64);
        let uri = format!("mygs://play?host=den&source=steam&game={id}");
        assert!(Pending::new("mygs://other", Duration::ZERO).is_none());
        let pending = Pending::new(&uri, Duration::from_secs(5)).unwrap();
        let other = game(&id, "up", json!({}));
        let listed = game(&id, "den", json!({}));
        assert_eq!(
            pending.target(std::slice::from_ref(&other), Duration::from_secs(6)),
            Ok(None)
        );
        assert_eq!(
            pending.target(&[other.clone(), listed], Duration::from_secs(6)),
            Ok(Some(format!("den:{id}")))
        );
        assert_eq!(pending.target(&[other], Duration::from_secs(65)), Err(()));
    }
}
