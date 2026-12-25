//! Epic Play with a pending update or no connection.
use crate::EpicLaunchError;
use anyhow::{Result, bail};

/// Launch actions of the Epic update choice; the host handles `UPDATE_AND_PLAY` itself.
pub const UPDATE_AND_PLAY: &str = "epic-update-and-play";
pub const PLAY_OFFLINE: &str = "epic-play-offline";

/// Whether the first Legendary launch runs offline: only when the owner chose it.
pub(crate) fn offline_requested(action: Option<&str>, can_run_offline: bool) -> Result<bool> {
    match action {
        None => Ok(false),
        Some(PLAY_OFFLINE) if can_run_offline => Ok(true),
        Some(PLAY_OFFLINE) => Err(EpicLaunchError::ConnectionRequired.into()),
        Some(_) => bail!("invalid-launch-action"),
    }
}

pub(crate) enum Next {
    RetryOffline,
    Fail(anyhow::Error),
}

/// After an online launch failed. No connection plays offline when the game supports it;
/// a pending update becomes the update choice, with Play offline when the game supports it.
pub(crate) fn after_online_failure(error: anyhow::Error, can_run_offline: bool) -> Next {
    match error.downcast_ref::<EpicLaunchError>() {
        Some(EpicLaunchError::Network) if can_run_offline => Next::RetryOffline,
        Some(EpicLaunchError::Network) => Next::Fail(EpicLaunchError::ConnectionRequired.into()),
        Some(EpicLaunchError::UpdateRequired) if can_run_offline => {
            Next::Fail(EpicLaunchError::UpdateOrOffline.into())
        }
        _ => Next::Fail(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(next: Next) -> Option<EpicLaunchError> {
        match next {
            Next::RetryOffline => None,
            Next::Fail(error) => Some(*error.downcast_ref::<EpicLaunchError>().unwrap()),
        }
    }

    #[test]
    fn only_the_owner_choice_starts_offline() {
        assert!(!offline_requested(None, true).unwrap());
        assert!(offline_requested(Some(PLAY_OFFLINE), true).unwrap());
        let refused = offline_requested(Some(PLAY_OFFLINE), false).unwrap_err();
        assert_eq!(
            refused.downcast_ref::<EpicLaunchError>(),
            Some(&EpicLaunchError::ConnectionRequired)
        );
        assert!(offline_requested(Some(UPDATE_AND_PLAY), true).is_err());
        assert!(offline_requested(Some("cloud-local"), true).is_err());
    }

    #[test]
    fn no_connection_plays_offline_only_when_the_game_can() {
        assert!(failed(after_online_failure(EpicLaunchError::Network.into(), true)).is_none());
        assert_eq!(
            failed(after_online_failure(EpicLaunchError::Network.into(), false)),
            Some(EpicLaunchError::ConnectionRequired)
        );
    }

    #[test]
    fn a_pending_update_offers_play_offline_only_when_the_game_can() {
        assert_eq!(
            failed(after_online_failure(
                EpicLaunchError::UpdateRequired.into(),
                true
            )),
            Some(EpicLaunchError::UpdateOrOffline)
        );
        assert_eq!(
            failed(after_online_failure(
                EpicLaunchError::UpdateRequired.into(),
                false
            )),
            Some(EpicLaunchError::UpdateRequired)
        );
        assert_eq!(
            EpicLaunchError::UpdateOrOffline.choice().unwrap(),
            serde_json::json!({"choice":"epic_update","actions":[UPDATE_AND_PLAY, PLAY_OFFLINE, "cancel"]})
        );
        assert_eq!(
            EpicLaunchError::UpdateRequired.choice().unwrap()["actions"],
            serde_json::json!([UPDATE_AND_PLAY, "cancel"])
        );
        assert_eq!(
            EpicLaunchError::ConnectionRequired.choice().unwrap()["choice"],
            "epic_connection"
        );
        assert!(EpicLaunchError::Network.choice().is_none());
        assert_eq!(
            failed(after_online_failure(
                EpicLaunchError::SessionRequired.into(),
                true
            )),
            Some(EpicLaunchError::SessionRequired)
        );
    }

    #[test]
    fn codes_never_contain_each_other() {
        // The launch strip finds a code inside the launcher's error text.
        for a in EpicLaunchError::ALL {
            assert_eq!(EpicLaunchError::from_code(a.code()), Some(a));
            for b in EpicLaunchError::ALL {
                assert!(a == b || !a.code().contains(b.code()));
            }
        }
    }
}
