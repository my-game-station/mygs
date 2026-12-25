//! What a host plays now, for every member of its group: one record per host, since a host
//! runs one game. The host itself is the only source of its record.
use super::DeviceId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayState {
    Starting,
    Playing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NowPlaying {
    /// The host the game runs on (its group device id).
    pub host: DeviceId,
    /// None: the host plays nothing.
    pub game: Option<String>,
    /// The device that shows the game; the host itself for its own window.
    pub screen: DeviceId,
    pub screen_name: String,
    pub state: PlayState,
    /// When this game (or this stop) began, in ms since the epoch.
    pub started_at: u64,
    /// Bumped on every change of the record.
    pub seq: u32,
}

/// The longest game id or screen name a record carries, in bytes.
pub const MAX_TEXT: usize = 256;
/// How far ahead of this device's clock a record's `started_at` may be.
const MAX_AHEAD_MS: u64 = 24 * 60 * 60 * 1000;

impl NowPlaying {
    /// A record a member may send: a group device id for its host, a device id (group or
    /// client shaped, or none) for its screen, short texts without control characters, and
    /// a start no more than a day ahead of `now_ms`.
    pub fn valid(&self, now_ms: u64) -> bool {
        let text = |t: &str| t.len() <= MAX_TEXT && !t.chars().any(char::is_control);
        self.host.len() == 64
            && self
                .host
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && self.screen.len() <= 64
            && self
                .screen
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'-')
            && self
                .game
                .as_deref()
                .is_none_or(|game| !game.is_empty() && text(game))
            && text(&self.screen_name)
            && self.started_at <= now_ms.saturating_add(MAX_AHEAD_MS)
    }

    /// The newest `(started_at, seq)` per host wins.
    pub fn order(&self) -> (u64, u32) {
        (self.started_at, self.seq)
    }

    /// The same record apart from its stamp.
    pub fn same_as(&self, other: &NowPlaying) -> bool {
        (
            &self.host,
            &self.game,
            &self.screen,
            &self.screen_name,
            self.state,
        ) == (
            &other.host,
            &other.game,
            &other.screen,
            &other.screen_name,
            other.state,
        )
    }

    /// `next` stamped after `self`: a new game (or a stop) starts at `now_ms`, any change
    /// bumps `seq`, an unchanged record keeps its stamp.
    pub fn follow(previous: Option<&NowPlaying>, mut next: NowPlaying, now_ms: u64) -> NowPlaying {
        match previous {
            Some(previous) if previous.same_as(&next) => previous.clone(),
            Some(previous) => {
                next.seq = previous.seq.wrapping_add(1);
                next.started_at = if previous.game == next.game {
                    previous.started_at
                } else {
                    now_ms.max(previous.started_at)
                };
                next
            }
            None => {
                next.seq = 0;
                next.started_at = now_ms;
                next
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(game: Option<&str>, screen: &str) -> NowPlaying {
        NowPlaying {
            host: "h".into(),
            game: game.map(str::to_owned),
            screen: screen.into(),
            screen_name: screen.into(),
            state: PlayState::Playing,
            started_at: 0,
            seq: 0,
        }
    }

    #[test]
    fn oversized_malformed_or_future_records_are_not_valid() {
        let now = 1_000_000;
        let good = NowPlaying {
            host: "a".repeat(64),
            screen: "0a1b2c3d-0000-4000-8000-00000000abcd".into(),
            started_at: now,
            ..record(Some("g"), "x")
        };
        assert!(good.valid(now));
        let bad = [
            NowPlaying {
                host: "h".into(),
                ..good.clone()
            },
            NowPlaying {
                host: "A".repeat(64),
                ..good.clone()
            },
            NowPlaying {
                screen: "../x".into(),
                ..good.clone()
            },
            NowPlaying {
                screen: "a".repeat(65),
                ..good.clone()
            },
            NowPlaying {
                game: Some("g".repeat(MAX_TEXT + 1)),
                ..good.clone()
            },
            NowPlaying {
                game: Some(String::new()),
                ..good.clone()
            },
            NowPlaying {
                screen_name: "n".repeat(MAX_TEXT + 1),
                ..good.clone()
            },
            NowPlaying {
                screen_name: "a\nb".into(),
                ..good.clone()
            },
            NowPlaying {
                started_at: now + MAX_AHEAD_MS + 1,
                ..good.clone()
            },
        ];
        for record in bad {
            assert!(!record.valid(now), "{record:?}");
        }
    }

    #[test]
    fn a_change_is_newer_and_an_unchanged_record_keeps_its_stamp() {
        let first = NowPlaying::follow(None, record(Some("g"), "h"), 100);
        assert_eq!(first.order(), (100, 0));
        let same = NowPlaying::follow(Some(&first), record(Some("g"), "h"), 200);
        assert_eq!(same.order(), (100, 0));
        let moved = NowPlaying::follow(Some(&first), record(Some("g"), "tv"), 300);
        assert_eq!(moved.order(), (100, 1), "same game, new screen");
        let stopped = NowPlaying::follow(Some(&moved), record(None, "h"), 400);
        assert_eq!(stopped.order(), (400, 2));
        assert!(stopped.order() > moved.order());
        let wire = serde_json::to_value(&stopped).unwrap();
        assert_eq!(wire["state"], "playing");
        assert_eq!(serde_json::from_value::<NowPlaying>(wire).unwrap(), stopped);
    }
}
