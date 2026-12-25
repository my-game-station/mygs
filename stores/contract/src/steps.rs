//! The plain step a job shows with its spinner while it moves no data (owner design,
//! 13 December 2026). Only these words reach a screen: `known` drops any other text, so no
//! countdown, retry count, error code or technical name is ever shown.
pub const STARTING_DOWNLOAD: &str = "Starting download";
pub const SIGNING_IN_TO_STEAM: &str = "Signing in to Steam";
pub const WAITING_FOR_STEAM: &str = "Waiting for Steam";
pub const PREPARING: &str = "Preparing";
pub const QUEUED: &str = "Queued";
pub const CHECKING_FILES: &str = "Checking files";
pub const FINISHING: &str = "Finishing";
pub const SETTING_UP_STEAM: &str = "Setting up Steam";
pub const MOVING_PROGRESS: &str = "Moving progress";

pub const ALL: [&str; 9] = [
    STARTING_DOWNLOAD,
    SIGNING_IN_TO_STEAM,
    WAITING_FOR_STEAM,
    PREPARING,
    QUEUED,
    CHECKING_FILES,
    FINISHING,
    SETTING_UP_STEAM,
    MOVING_PROGRESS,
];

/// `text` when it is one of the fixed steps, exactly.
pub fn known(text: &str) -> Option<&'static str> {
    ALL.into_iter().find(|step| *step == text)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_fixed_steps_pass() {
        for step in super::ALL {
            assert_eq!(super::known(step), Some(step));
        }
        for other in [
            "",
            "Retrying",
            "preparing",
            "Preparing ",
            "Waiting for Steam (30 s)",
            "rate-limited",
            "/home/user/game",
        ] {
            assert_eq!(super::known(other), None, "{other:?}");
        }
    }
}
