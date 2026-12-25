//! Invitations to bring this device's controllers to a game another host runs (A7b) were
//! notifications ("GamingPc is playing Tricky Towers", action `join_controllers`). The owner
//! wants no notification when a game starts, moves, is joined or stops:
//! joining stays on the game page (`controllers.join`). At start the daemon resolves any
//! invitation an older version left open, so no bell keeps one.
use super::notifications::Notifications;

pub const KEY_PREFIX: &str = "controllers:invite:";

/// Resolves every invitation left open.
pub fn resolve_left(store: &Notifications) {
    store.resolve_stale(KEY_PREFIX, &[]);
}

#[cfg(test)]
mod tests {
    use super::super::notifications::{Kind, Severity};
    use super::*;

    #[test]
    fn an_invitation_an_older_version_left_is_resolved_and_none_is_posted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Notifications::open(&dir.path().join("mygs/notifications.json")).unwrap();
        let key = format!("{KEY_PREFIX}host:inst-1");
        store.post(
            &key,
            Kind::Event,
            Severity::Info,
            "GamingPc is playing Cuphead",
            "",
            None,
        );
        resolve_left(&store);
        assert!(!store.is_open(&key));
    }
}
