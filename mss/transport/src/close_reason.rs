//! Why a session ended, as a stable code. The host sends the code as the QUIC application close
//! code and keeps the old reason text byte-identical, so older clients that match the text keep
//! working (none reads the code today, it was always 0). A client that gets code 0 from an old
//! host falls back to the text. Clients pick their advice from the code, never from wording.
//! Codes 5 to 12 and 14 say how a game ended; they are closed with the old text
//! "game ended", so an older client reads them as Game ended.
use serde::{Deserialize, Serialize};

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CloseReason {
    // Sent by the host.
    GameEnded = 1,
    StreamFailed = 2,
    DeviceRevoked = 3,
    HostStopping = 4,
    /// The game quit by itself (exit 0).
    GameQuit = 5,
    /// Closed through MyGS: Close from any device, the overlay or the host.
    ClosedByMygs = 6,
    /// A fatal signal (SEGV, BUS, ILL, FPE, ABRT, TRAP, SYS).
    GameCrashed = 7,
    /// Killed or terminated from outside MyGS (KILL, TERM, INT, HUP, QUIT).
    GameKilled = 8,
    /// Another non-zero exit; many games do this on a normal quit, so it is no crash.
    GameExitedWithError = 9,
    /// The store's session stopped the game.
    StoreFailed = 10,
    /// The disconnect grace ran out with no device back.
    GraceExpired = 11,
    /// The game never started on the host (it never reached its store).
    GameNotStarted = 12,
    /// The stream ended with no typed reason from the host: a viewer whose
    /// screen left, a failed connection, an old host's untyped close. Shown as before: the
    /// connection was lost, or the start step that failed.
    ConnectionEnded = 13,
    /// The game's own program exited while only its store launcher stayed.
    GameExitedLauncherLeft = 14,
    // Detected by the client.
    NoVideoPackets = 20,
    NoKeyframe = 21,
    DecoderFailed = 22,
    NetworkLost = 23,
    /// A decoder call did not return for 2 s; Android ends the stream from a watcher thread.
    DecoderHung = 24,
}
impl CloseReason {
    pub const ALL: [Self; 19] = [
        Self::GameEnded,
        Self::StreamFailed,
        Self::DeviceRevoked,
        Self::HostStopping,
        Self::GameQuit,
        Self::ClosedByMygs,
        Self::GameCrashed,
        Self::GameKilled,
        Self::GameExitedWithError,
        Self::StoreFailed,
        Self::GraceExpired,
        Self::GameNotStarted,
        Self::NoVideoPackets,
        Self::NoKeyframe,
        Self::DecoderFailed,
        Self::NetworkLost,
        Self::DecoderHung,
        Self::ConnectionEnded,
        Self::GameExitedLauncherLeft,
    ];
    /// The QUIC application close code.
    pub fn code(self) -> u32 {
        self as u32
    }
    /// The reason text old clients match. Client-detected reasons are never sent by a host.
    /// How a game ended (codes 5 to 12 and 14) keeps the old "game ended".
    pub fn text(self) -> &'static [u8] {
        match self {
            Self::GameEnded
            | Self::GameQuit
            | Self::ClosedByMygs
            | Self::GameCrashed
            | Self::GameKilled
            | Self::GameExitedWithError
            | Self::StoreFailed
            | Self::GraceExpired
            | Self::GameNotStarted
            | Self::GameExitedLauncherLeft => b"game ended",
            Self::StreamFailed => b"stream failed",
            Self::DeviceRevoked => b"device revoked",
            Self::HostStopping => b"host stopping",
            Self::NoVideoPackets => b"no video packets",
            Self::NoKeyframe => b"no keyframe",
            Self::DecoderFailed => b"decoder failed",
            Self::NetworkLost => b"network lost",
            Self::DecoderHung => b"decoder hung",
            Self::ConnectionEnded => b"connection ended",
        }
    }
    /// The arguments of `Connection::close`: the code and the unchanged text.
    pub fn close_args(self) -> (quinn::VarInt, &'static [u8]) {
        (self.code().into(), self.text())
    }
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.code() == code)
    }
    /// The reason of a received close: the code when set, else the text of an older host.
    /// The text is shared, so it maps to the first reason with it (Game ended).
    pub fn from_close(code: u64, reason: &[u8]) -> Option<Self> {
        u32::try_from(code)
            .ok()
            .and_then(Self::from_code)
            .or_else(|| Self::ALL.into_iter().find(|r| r.text() == reason))
    }
    /// Whether the host says the game itself ended (codes 1, 5 to 12 and 14, all closed with
    /// "game ended"): a receiver ends cleanly and shows the line for the id.
    pub fn game_over(self) -> bool {
        matches!(
            self,
            Self::GameEnded
                | Self::GameQuit
                | Self::ClosedByMygs
                | Self::GameCrashed
                | Self::GameKilled
                | Self::GameExitedWithError
                | Self::StoreFailed
                | Self::GraceExpired
                | Self::GameNotStarted
                | Self::GameExitedLauncherLeft
        )
    }
    /// Whether this end is a normal one: shown in a neutral colour, never as a failure.
    pub fn neutral(self) -> bool {
        matches!(self, Self::GameEnded | Self::GameQuit | Self::ClosedByMygs)
    }
    /// One sentence for the person, used by myclient and the desktop bridge. Android
    /// (EndReason.kt) and the Linux app (state/gameEnd.ts) keep their own one-line wording for
    /// the same ids; the table tests check the ids, not the words.
    pub fn advice(self) -> &'static str {
        match self {
            Self::GameEnded | Self::GameQuit => "The game ended on the host.",
            Self::ClosedByMygs => "The game was closed from MyGS.",
            Self::GameCrashed => "The game crashed on the host.",
            Self::GameKilled => "The game was stopped outside MyGS.",
            Self::GameExitedWithError => "The game quit with an error.",
            Self::StoreFailed => "The store stopped the game. Launch it again.",
            Self::GraceExpired => "The host closed the game after no device returned.",
            Self::GameNotStarted => "The game did not start on the host. Launch it again.",
            Self::GameExitedLauncherLeft => "The game closed; its launcher stayed open.",
            Self::StreamFailed => {
                "The host could not keep the stream going. Launch the game again, and lower the resolution or bitrate if it repeats."
            }
            Self::DeviceRevoked => "The host removed this device. Pair it again to connect.",
            Self::HostStopping => "The host is shutting down. Start it again and reconnect.",
            Self::NoVideoPackets => {
                "No picture reached this device. Check the network and the host firewall, or switch the video transport."
            }
            Self::NoKeyframe => {
                "The picture never started. Reconnect, and lower the resolution or frame rate if it repeats."
            }
            Self::DecoderFailed => {
                "This device could not decode the picture. Choose Auto codec or lower the resolution or frame rate."
            }
            Self::NetworkLost => {
                "The connection dropped. Move closer to the router or use a wired link, then reconnect."
            }
            Self::DecoderHung => {
                "The decoder on this device stopped responding. Reconnect, and choose another codec if it repeats."
            }
            Self::ConnectionEnded => "The connection to the host was lost.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn code_round_trips_and_old_text_is_unchanged() {
        for r in CloseReason::ALL {
            assert_eq!(CloseReason::from_close(r.code().into(), b""), Some(r));
            // How a game ended is sent with the old text: an old client reads Game ended.
            let old = if r.game_over() {
                CloseReason::GameEnded
            } else {
                r
            };
            assert_eq!(CloseReason::from_close(0, r.text()), Some(old));
            assert!(!r.advice().is_empty() && !r.advice().contains('\u{2014}'));
        }
        assert_eq!(CloseReason::GameEnded.close_args().1, b"game ended");
        assert_eq!(CloseReason::StreamFailed.text(), b"stream failed");
        assert_eq!(CloseReason::DeviceRevoked.text(), b"device revoked");
        assert_eq!(CloseReason::HostStopping.text(), b"host stopping");
        let codes: std::collections::HashSet<_> =
            CloseReason::ALL.iter().map(|r| r.code()).collect();
        assert_eq!(codes.len(), CloseReason::ALL.len());
        assert!(!codes.contains(&0));
    }
    #[test]
    fn an_old_host_close_is_read_by_its_text_and_unknowns_stay_none() {
        assert_eq!(
            CloseReason::from_close(0, b"host stopping"),
            Some(CloseReason::HostStopping)
        );
        assert_eq!(CloseReason::from_close(0, b"continued on Phone"), None);
        assert_eq!(CloseReason::from_close(9999, b"x"), None);
    }
    #[test]
    fn serde_ids_match_the_android_table() {
        let ids: Vec<String> = CloseReason::ALL
            .iter()
            .map(|r| {
                serde_json::to_value(r)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let kt = include_str!(
            "../../../apps/android/core/src/main/java/app/mygs/core/stream/EndReason.kt"
        );
        // connection-ended has no advice of its own: it shows the generic connection-lost line.
        assert!(kt.contains("CONNECTION_ENDED = \"connection-ended\""));
        for id in ids.into_iter().filter(|id| id != "connection-ended") {
            assert!(kt.contains(&format!("\"{id}\" to")), "{id}");
        }
    }
    #[test]
    fn how_a_game_ended_reads_as_game_ended_to_an_old_client() {
        // An old client knows only codes 1 to 4 and 20 to 23, then falls back to the text.
        let old_table = &CloseReason::ALL[..4];
        for r in [5u32, 6, 7, 8, 9, 10, 11, 12] {
            let reason = CloseReason::from_code(r).unwrap();
            assert!(old_table.iter().all(|o| o.code() != r));
            assert_eq!(reason.text(), b"game ended");
            assert_eq!(reason.close_args().0, quinn::VarInt::from_u32(r));
        }
        assert!(CloseReason::GameQuit.neutral() && CloseReason::ClosedByMygs.neutral());
        assert!(!CloseReason::GameCrashed.neutral() && !CloseReason::GameKilled.neutral());
    }
    #[test]
    fn connection_ended_is_typed_and_an_old_receiver_sees_the_old_text() {
        let ended = CloseReason::ConnectionEnded;
        assert_eq!(ended.code(), 13);
        assert_eq!(serde_json::to_value(ended).unwrap(), "connection-ended");
        assert_eq!(CloseReason::from_close(13, b"viewing ended"), Some(ended));
        // An old host's untyped close of a failed connection reads as the same end.
        assert_eq!(CloseReason::from_close(0, b"connection ended"), Some(ended));
        // An old receiver knows no code 13 and no "viewing ended" text: untyped, as before.
        let old_table = &CloseReason::ALL[..17];
        assert!(old_table.iter().all(|o| o.code() != 13));
        assert!(old_table.iter().all(|o| o.text() != b"viewing ended"));
        assert_eq!(ended.text(), b"connection ended");
        assert!(!ended.game_over() && !ended.neutral());
    }
    #[test]
    fn a_new_code_beats_unknown_text() {
        assert_eq!(
            CloseReason::from_close(2, b"something new"),
            Some(CloseReason::StreamFailed)
        );
    }
}
