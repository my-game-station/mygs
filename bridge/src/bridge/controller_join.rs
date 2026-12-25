//! Join a game on another host with this device's controllers only. The daemon owns the
//! relay (`controllers.join` on its control socket); the app lends its native navigation
//! first and gets it back only when the daemon reports idle (`navigation::LOAN`).
use super::{connection, control, control_within, host, remote, text};
use crate::navigation::LOAN;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;

/// `{host, instance}`: `instance` is the `instance` of that host's
/// `GET /mygs/v1/controller-session`, the game instance `AttachControllers` names (its
/// wire field is still `session_id`), not the screen's session id.
pub(super) async fn join(p: &Value) -> Result<Value> {
    let session = text(p, "instance")?.to_owned();
    let device = host(p);
    ensure!(device != "local", "join a game on another device");
    // Navigation lets go before the relay opens a controller.
    let _join = LOAN.begin_join();
    ensure!(
        LOAN.lent(Duration::from_secs(1)).await,
        "controllers are still in use by the launcher"
    );
    // The address that answers now; the daemon's child connects there with this device's key.
    let (_endpoint, reached) = connection(device).await?;
    let endpoint = reached.remote_address().to_string();
    reached.close(0u32.into(), b"done");
    control(
        json!({"host":device,"session_id":session,"endpoint":endpoint}),
        "controllers.join",
    )
    .await
}
pub(super) async fn leave() -> Result<Value> {
    control(json!({}), "controllers.leave").await
}
/// Swap two players (numbered from 1) of the game `sessionId` on `host`, as of `roster`:
/// this host through its daemon, another as any device paired with it.
pub(super) async fn swap(p: &Value) -> Result<Value> {
    let players: [u8; 2] = serde_json::from_value(p["players"].clone()).context("players")?;
    let roster = p["roster"].as_u64().context("roster")?;
    let swap = json!({"session_id":text(p, "sessionId")?,"players":players,"roster":roster});
    if host(p) == "local" {
        return control(swap, "controllers.swap").await;
    }
    let mut action = swap;
    action["type"] = json!("swap_controllers");
    remote(host(p), action).await
}
/// Join with controller on this host's own panel: `{sessionId}` of the game running here.
pub(super) async fn join_host(p: &Value) -> Result<Value> {
    ensure!(
        host(p) == "local",
        "only this host adds its own controllers"
    );
    control(
        json!({"session_id":text(p, "sessionId")?}),
        "controllers.join_host",
    )
    .await
}
/// Leave on one of this host's own controller rows: `{player, sessionId}` of the game
/// running here. Only this host frees its own pads.
pub(super) async fn leave_host(p: &Value) -> Result<Value> {
    control(leave_host_request(p)?, "controllers.leave_host").await
}
fn leave_host_request(p: &Value) -> Result<Value> {
    ensure!(
        host(p) == "local",
        "only this host frees its own controllers"
    );
    let player = p["player"]
        .as_u64()
        .filter(|n| (1..=4).contains(n))
        .context("player")?;
    Ok(json!({"player":player,"session_id":text(p, "sessionId")?}))
}
pub(super) async fn status() -> Result<Value> {
    control_within(json!({}), "controllers.status", Duration::from_secs(2)).await
}

/// Whether the daemon's answer keeps the controllers lent: Some(false) returns them, None
/// keeps the current choice. No daemon (no socket, refused) or one without joins holds
/// none; any other failure decides nothing.
pub(crate) fn lent_by(status: &Result<Value>) -> Option<bool> {
    match status {
        Ok(reply) => Some(reply["state"].as_str() != Some("idle") || reply["host_playing"] == true),
        Err(error) => {
            let absent = error.chain().any(|cause| {
                cause.downcast_ref::<std::io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    )
                }) || cause.to_string().contains("unknown-request")
            });
            absent.then_some(false)
        }
    }
}
/// Runs for the app's life: the daemon's join state decides who reads the controllers.
pub async fn watch() {
    loop {
        let seen = LOAN.observe();
        let reply = status().await;
        if let Some(lent) = lent_by(&reply) {
            LOAN.report(seen, lent);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn leave_host_names_the_player_and_game_of_this_host_only() {
        assert_eq!(
            leave_host_request(&json!({"player":3,"sessionId":"ef56"})).unwrap(),
            json!({"player":3,"session_id":"ef56"})
        );
        for bad in [
            json!({"hostId":"p1","player":3,"sessionId":"ef56"}),
            json!({"player":0,"sessionId":"ef56"}),
            json!({"player":5,"sessionId":"ef56"}),
            json!({"player":2}),
        ] {
            assert!(leave_host_request(&bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn only_an_idle_or_absent_daemon_returns_the_controllers() {
        assert_eq!(lent_by(&Ok(json!({"ok":true,"state":"idle"}))), Some(false));
        for state in ["joining", "joined", "leaving"] {
            assert_eq!(lent_by(&Ok(json!({"ok":true,"state":state}))), Some(true));
        }
        // One of this host's own controllers plays the game streamed from here.
        let playing = json!({"ok":true,"state":"idle","host_playing":true});
        assert_eq!(lent_by(&Ok(playing)), Some(true));
        let watching = json!({"ok":true,"state":"idle","host_playing":false});
        assert_eq!(lent_by(&Ok(watching)), Some(false));
        let gone = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(lent_by(&Err(gone)), Some(false));
        let refused =
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionRefused))
                .context("control.sock");
        assert_eq!(lent_by(&Err(refused)), Some(false));
        assert_eq!(
            lent_by(&Err(anyhow::anyhow!("unknown-request"))),
            Some(false)
        );
        // A slow or restarting daemon may still hold a join.
        assert_eq!(
            lent_by(&Err(anyhow::anyhow!("local service timed out"))),
            None
        );
    }
}
