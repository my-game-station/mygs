//! `Action::Controllers`: controllers that arrive while a session runs.
//! Under the host lock `plan`, off it `LateArrivals::build`, under it again `seat`.
use crate::controller_seats::{ABSENT_PLAYER, RAW_PLAYER, STALE_ROSTER};
use crate::runtime::{
    AttachedSeats, BuiltArrivals, LateArrivals, RunningGame, SwapBuilt, SwapPending,
};
use anyhow::{Context, Result, ensure};
use myinput::{ControllerArrival, EmulatorKind, MAX_CONTROLLER_SLOTS};

/// `running`: the session this connection owns. Arrivals are validated here.
pub fn plan(
    running: Option<&mut RunningGame>,
    arrivals: Vec<ControllerArrival>,
) -> Result<LateArrivals> {
    running
        .context("only the device playing this game adds controllers")?
        .plan_arrivals(arrivals)
}

/// Seats what was built, unless the session ended or changed meanwhile (the devices are dropped).
pub async fn seat(
    running: Option<&mut RunningGame>,
    built: Result<BuiltArrivals>,
) -> Result<Vec<(u8, EmulatorKind)>> {
    let built = built?;
    running
        .context("the session changed while the controller was set up")?
        .seat_arrivals(built)
        .await
}

/// Swap players (`Action::SwapControllers`, management `controller-swap`): planned under
/// the host lock, built off it (`swap_build`), finished under it again. Any paired device
/// and host-local control may swap. Players count from 1.
pub fn swap_plan(
    running: Option<&mut dyn AttachedSeats>,
    session_id: &str,
    players: [u8; 2],
    roster: u64,
) -> Result<Option<SwapPending>> {
    let seats = players.map(|p| p.wrapping_sub(1));
    ensure!(
        seats.iter().all(|&n| usize::from(n) < MAX_CONTROLLER_SLOTS),
        ABSENT_PLAYER
    );
    running
        .context(NOT_OWNER)?
        .swap_players(session_id, seats, roster)
}
pub async fn swap_build(planned: Result<Option<SwapPending>>) -> Result<Option<SwapBuilt>> {
    Ok(match planned? {
        Some(pending) => Some(pending.build().await),
        None => None,
    })
}
/// The swap's outcome as a stable code: the cause is logged here, never sent.
pub fn swap_finish(
    running: Option<&mut dyn AttachedSeats>,
    built: Result<Option<SwapBuilt>>,
) -> Result<()> {
    let result = built.and_then(|built| match built {
        Some(built) => running.context(NOT_OWNER)?.finish_swap(built),
        None => Ok(()),
    });
    result.map_err(|error| {
        let text = error.to_string();
        let code = [STALE_ROSTER, ABSENT_PLAYER, RAW_PLAYER, NOT_OWNER]
            .into_iter()
            .find(|code| text == *code)
            .unwrap_or_else(|| {
                mygs_library::log::line("host", &format!("swap players failed: {error:#}"));
                "swap_failed"
            });
        anyhow::anyhow!(code)
    })
}
const NOT_OWNER: &str = "not_owner";

/// Only the connection that owns the running session adds players.
pub fn is_owner(owner_connection: Option<usize>, running: bool, connection: usize) -> bool {
    running && owner_connection == Some(connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controllers_action_is_refused_from_another_connection() {
        assert!(is_owner(Some(7), true, 7));
        assert!(!is_owner(Some(7), true, 8), "another connection");
        assert!(!is_owner(None, true, 7), "the owner left");
        assert!(!is_owner(Some(7), false, 7), "no game running");
    }
}
