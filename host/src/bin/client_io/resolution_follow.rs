//! The receiver's side of `resolution-follow-v1`:
//! it lists its screen, reads `resolution.status` and prints it for the app (`MyGS resolution: `).
//! An older host's `ask` field is ignored: the host never asks.
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

pub const CAPABILITY: &str = "resolution-follow-v1";

/// The receiver capabilities to list when this receiver reads session events: the follow when
/// the host follows, and this screen's pixels always, since the game's screen is the playing
/// device's full screen. A host's own self-stream gets no follow but needs its screen.
pub fn entries(server: &[String], session_events: bool, screen: Option<[u32; 2]>) -> Vec<String> {
    if !session_events {
        return vec![];
    }
    let follows = server.iter().any(|c| c == CAPABILITY);
    follows
        .then(|| CAPABILITY.to_owned())
        .into_iter()
        .chain(screen.map(|[w, h]| format!("screen-{w}x{h}")))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Status {
    pub mode: String,
    pub game: Option<[u32; 2]>,
    pub stream: [u32; 2],
}

/// `None` for an event that is not `resolution.status`.
pub fn status(event: &Value) -> Option<Result<Status>> {
    if event.get("type")?.as_str()? != "resolution.status" {
        return None;
    }
    Some((|| {
        let status: Status = serde_json::from_value(event.clone())?;
        let size = |[w, h]: [u32; 2]| (1..=16384).contains(&w) && (1..=16384).contains(&h);
        ensure!(
            ["auto", "fixed", "settings"].contains(&status.mode.as_str())
                && size(status.stream)
                && status.game.is_none_or(size),
            "invalid resolution status"
        );
        Ok(status)
    })())
}

impl Status {
    /// The app's line: what the overlay's Resolution row shows.
    pub fn line(&self) -> String {
        json!({"mode": self.mode, "game": self.game, "stream": self.stream}).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_follow_is_listed_to_a_following_host_and_the_screen_to_every_live_one() {
        let host = [CAPABILITY.to_owned()];
        assert_eq!(
            entries(&host, true, Some([2560, 1440])),
            ["resolution-follow-v1", "screen-2560x1440"]
        );
        assert_eq!(entries(&host, true, None), ["resolution-follow-v1"]);
        assert!(entries(&host, false, Some([2560, 1440])).is_empty());
        // A self-stream (Play here of a phone's game, 17 December 2026): the host offers no
        // follow, and without its screen the game kept the phone's 2412x1080 screen.
        assert_eq!(entries(&[], true, Some([3840, 2160])), ["screen-3840x2160"]);
        assert!(entries(&[], false, Some([3840, 2160])).is_empty());
    }

    #[test]
    fn resolution_status_is_read_and_others_are_left_alone() {
        let event = json!({"type":"resolution.status","mode":"auto","game":[1920,1080],
            "stream":[1920,1080],"ask":false});
        let read = status(&event).unwrap().unwrap();
        assert_eq!(read.game, Some([1920, 1080]));
        assert_eq!(
            read.line(),
            r#"{"game":[1920,1080],"mode":"auto","stream":[1920,1080]}"#
        );
        let unseen = json!({"type":"resolution.status","mode":"settings","game":null,
            "stream":[1280,720],"ask":false});
        assert_eq!(status(&unseen).unwrap().unwrap().game, None);
        // An older host's ask is read and ignored.
        let ask = json!({"type":"resolution.status","mode":"settings","game":[3840,2160],
            "stream":[1920,1080],"ask":true});
        assert_eq!(status(&ask).unwrap().unwrap().game, Some([3840, 2160]));
        for bad in [
            json!({"type":"resolution.status","mode":"later","game":null,"stream":[1,1],"ask":false}),
            json!({"type":"resolution.status","mode":"auto","game":[0,1080],"stream":[1,1],"ask":false}),
            json!({"type":"resolution.status","mode":"auto","game":null,"ask":false}),
        ] {
            assert!(status(&bad).unwrap().is_err(), "{bad}");
        }
        assert!(status(&json!({"type":"capture.status","state":"waiting"})).is_none());
        assert!(
            status(&json!({"epoch":4,"width":1280,"height":720,"fps":60,"video":"h264"})).is_none()
        );
    }
}
