//! `myclient HOST ... watch --play`: watch the game running on the host beside its
//! screen (build list 151, `Action::Watch`). The first request only reads the status; the
//! stream request is `Watch` in place of `Stream`, and nothing is sent as input until the
//! host says this screen leads (`Reply::role`).
use anyhow::{Result, ensure};
use mygs_host::{Action, ClientCapabilities, take_over::TakeOverFrom};

/// The stream request: `Watch` for a viewer, only to a host listing `viewers-v1`. `join`,
/// the game and lead the device chose Join for, goes only to a host listing `join-v1`.
pub fn open(
    watching: bool,
    join: Option<TakeOverFrom>,
    server: &[String],
    capabilities: ClientCapabilities,
) -> Result<Action> {
    if !watching {
        return Ok(Action::Stream { capabilities });
    }
    ensure!(
        server.iter().any(|c| c == mygs_host::VIEWERS_CAPABILITY),
        "this host cannot be watched"
    );
    let join = join.filter(|_| server.iter().any(|c| c == mygs_host::JOIN_CAPABILITY));
    Ok(Action::Watch { capabilities, join })
}

/// The media of a viewer carries its own epoch (`Reply::media_epoch`), not the screen's,
/// which the session id's first 16 hex digits name (`epoch_for_session`).
pub fn session(session: String, media_epoch: Option<u64>) -> Result<String> {
    let Some(epoch) = media_epoch else {
        return Ok(session);
    };
    ensure!(epoch != 0 && session.len() == 64, "invalid viewer epoch");
    Ok(format!("{epoch:016x}{}", &session[16..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewer_asks_watch_only_from_a_host_that_lists_it() {
        let caps = ClientCapabilities::default;
        assert!(matches!(
            open(false, None, &[], caps()).unwrap(),
            Action::Stream { .. }
        ));
        assert!(open(true, None, &[], caps()).is_err());
        let target = || {
            Some(TakeOverFrom {
                game: "cup".into(),
                device: "tv".into(),
            })
        };
        let mut server = vec![mygs_host::VIEWERS_CAPABILITY.to_owned()];
        // An older host gets the Watch it knows, without the Join target.
        let watch = serde_json::to_value(open(true, target(), &server, caps()).unwrap()).unwrap();
        assert_eq!(watch["type"], "watch");
        assert!(watch.get("join").is_none());
        server.push(mygs_host::JOIN_CAPABILITY.into());
        let join = serde_json::to_value(open(true, target(), &server, caps()).unwrap()).unwrap();
        assert_eq!(
            join["join"],
            serde_json::json!({"game": "cup", "device": "tv"})
        );
    }

    #[test]
    fn the_viewer_session_names_its_media_epoch() {
        let screen = format!("{:016x}{}", 7u64, "a".repeat(48));
        assert_eq!(session(screen.clone(), None).unwrap(), screen);
        let viewer = session(screen.clone(), Some(42)).unwrap();
        assert_eq!(mss_transport::epoch_for_session(&viewer).unwrap(), 42);
        assert_eq!(viewer[16..], screen[16..]);
        assert!(session(screen, Some(0)).is_err());
    }
}
