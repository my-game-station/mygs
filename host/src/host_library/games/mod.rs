//! The `/mygs/v1` route pattern of the daemon, and the request shape the game routes share.
use super::RunState;
use super::files::hex64;
use crate::feature::TrustedClient;
use serde_json::Value;
use std::path::Path;

/// Request bodies above this are refused (`413 body-too-large`).
pub(super) const MAX_BODY: usize = 16 * 1024;

/// One game route request (`/mygs/v1/games/<id>/marks`, `/mygs/v1/games/...`).
pub struct GameRequest<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub body: Option<&'a Value>,
    pub if_none_match: Option<&'a str>,
    pub client: Option<&'a TrustedClient>,
    pub run: &'a RunState,
    /// `<profile>/clients`.
    pub clients: &'a Path,
}

/// Whether `path` is one of the daemon's `/mygs/v1` routes (its `ROUTE` pattern).
pub fn library_route(path: &str) -> bool {
    if matches!(path, "/mygs/v1/library" | "/mygs/v1/host/metrics") {
        return true;
    }
    if let Some(rest) = path.strip_prefix("/mygs/v1/art/") {
        return rest.split_once('/').is_some_and(|(id, kind)| {
            hex64(id)
                && matches!(
                    kind,
                    "icon"
                        | "background"
                        | "cover"
                        | "logo"
                        | "thumb"
                        | "backdrop"
                        | "mark"
                        | "title"
                )
        });
    }
    super::marks::route(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_follow_the_daemon_pattern() {
        let id = "ab".repeat(32);
        assert!(library_route(&format!("/mygs/v1/games/{id}/marks")));
        for bad in [
            "",
            "nope",
            "settings",
            "settings/reset",
            "trophies",
            "content",
            "trophies/icon/0-12",
            "cheats",
            "cheats/remote",
            "cheats/remote/fetch",
            "marks/x",
        ] {
            assert!(
                !library_route(&format!("/mygs/v1/games/{id}/{bad}")),
                "{bad}"
            );
        }
        assert!(
            library_route("/mygs/v1/library")
                && library_route("/mygs/v1/host/metrics")
                && library_route(&format!("/mygs/v1/art/{id}/icon"))
                && library_route(&format!("/mygs/v1/art/{id}/cover"))
                && library_route(&format!("/mygs/v1/art/{id}/logo"))
        );
        // The small kinds the TV and phone ask for: without them the daemon answers 404 and the
        // apps fall back to full-size art.
        for kind in ["thumb", "backdrop", "mark", "title"] {
            assert!(
                library_route(&format!("/mygs/v1/art/{id}/{kind}")),
                "{kind}"
            );
        }
        assert!(
            !library_route(&format!("/mygs/v1/art/{id}/banner"))
                && !library_route("/mygs/v1/extensions")
        );
    }
}
