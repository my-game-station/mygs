//! Session ownership of an independently launched game.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

/// Host visibility is a source-owned Steam compatibility opt-in. It requires
/// a dedicated descendant supervisor; private PID isolation remains the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessVisibility {
    #[default]
    Private,
    HostSteam,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Game {
    #[serde(default)]
    pub process_visibility: ProcessVisibility,
    pub id: String,
    pub name: String,
    pub executable: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl Game {
    /// Sources can configure their runtime, but presentation and audio endpoints
    /// belong to the session. Explicit overrides could expose private play locally.
    pub fn validate_session_environment(&self) -> Result<()> {
        const RESERVED: &[&str] = &[
            "MYGS_EMULATOR_LOCK_FD",
            "MYGS_EMULATOR_LOCK_PATH",
            "MSS_SESSION_RUNTIME",
            "MSS_SESSION_FPS_FILE",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "WAYLAND_SOCKET",
            "XDG_RUNTIME_DIR",
            "GAMESCOPE_EIS_SOCKET",
            "PULSE_SERVER",
            "PULSE_SINK",
            "PIPEWIRE_REMOTE",
            "PIPEWIRE_RUNTIME_DIR",
        ];
        for (key, value) in &self.env {
            if RESERVED.contains(&key.as_str()) {
                bail!("source environment {key} conflicts with session-owned display/audio routing")
            }
            if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
                bail!("invalid source environment entry")
            }
            // POSIX names only: a key such as `--split-string` must never reach `env` as an option.
            let mut bytes = key.bytes();
            if !bytes
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                || !bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                bail!("source environment name {key:?} is not a valid variable name")
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct SessionState {
    pub game: Option<String>,
    owner: Option<String>,
    /// Screens joined beside the lead, in join order: (connection, device).
    joined: Vec<(usize, String)>,
    /// Live connections that previously led, kept to reject stale Close requests.
    demoted: HashSet<usize>,
    disconnect_deadline: Option<Instant>,
    grace: Duration,
}
impl SessionState {
    pub fn new(grace: Duration) -> Self {
        Self {
            game: None,
            owner: None,
            joined: Vec::new(),
            demoted: HashSet::new(),
            disconnect_deadline: None,
            grace,
        }
    }
    pub fn start(&mut self, game: String, owner: String) -> Result<()> {
        if self.is_running() {
            bail!("host busy")
        }
        if game.is_empty() || owner.is_empty() {
            bail!("empty game or device identity")
        }
        self.game = Some(game);
        self.owner = Some(owner);
        self.demoted.clear();
        self.disconnect_deadline = None;
        Ok(())
    }
    pub fn is_running(&self) -> bool {
        self.game.is_some()
    }
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }
    /// Records a screen the host admitted beside the lead, last in join order. A device that
    /// joins again replaces its earlier entry. Never the lead itself.
    pub fn add_viewer(&mut self, device: &str, connection: usize) -> Result<()> {
        if !self.is_running() {
            bail!("no game is running")
        }
        if device.is_empty() || self.owner.as_deref() == Some(device) {
            bail!("the screen is not an extra viewer")
        }
        self.joined
            .retain(|(c, d)| *c != connection && d.as_str() != device);
        self.joined.push((connection, device.to_owned()));
        Ok(())
    }
    pub fn remove_viewer(&mut self, connection: usize) {
        self.joined.retain(|(c, _)| *c != connection);
    }
    /// The lead's stream was replaced or ended for good: the joined screens ended with it.
    pub fn clear_viewers(&mut self) {
        self.joined.clear();
    }
    /// Joined devices in join order.
    pub fn viewers(&self) -> impl Iterator<Item = &str> {
        self.joined.iter().map(|(_, d)| d.as_str())
    }
    /// The connection a joined device watches on.
    pub fn joined_connection(&self, device: &str) -> Option<usize> {
        self.joined
            .iter()
            .find(|(_, d)| d == device)
            .map(|(c, _)| *c)
    }
    pub fn demoted(&self, connection: usize) -> bool {
        self.demoted.contains(&connection)
    }
    /// Forget a physically closed connection after its outstanding requests have stopped.
    pub fn forget_demoted(&mut self, connection: usize) {
        self.demoted.remove(&connection);
    }
    /// The lead on connection `lead` left: the earliest joined screen still `alive` becomes
    /// the lead, with no grace. None when no screen is left; the caller starts the grace.
    pub fn promote(
        &mut self,
        lead: usize,
        alive: impl Fn(usize) -> bool,
    ) -> Option<(usize, String)> {
        self.joined.retain(|(c, _)| alive(*c));
        if !self.is_running() || self.joined.is_empty() {
            return None;
        }
        let (connection, device) = self.joined.remove(0);
        self.owner = Some(device.clone());
        self.demoted.insert(lead);
        self.disconnect_deadline = None;
        Some((connection, device))
    }
    pub fn hand_over(&mut self, owner: &str) -> Result<()> {
        if !self.is_running() {
            bail!("no game is running")
        }
        if owner.is_empty() {
            bail!("empty device identity")
        }
        self.joined.clear();
        self.owner = Some(owner.to_owned());
        self.disconnect_deadline = None;
        Ok(())
    }
    /// Play here staged on the running stream: the lead moves to
    /// `owner`, every joined screen keeps watching, and the old lead's connection is demoted
    /// so a late Close from it closes nothing.
    pub fn move_lead(&mut self, owner: &str, old: Option<usize>) -> Result<()> {
        if !self.is_running() {
            bail!("no game is running")
        }
        if owner.is_empty() {
            bail!("empty device identity")
        }
        self.joined.retain(|(_, device)| device != owner);
        self.owner = Some(owner.to_owned());
        self.demoted.extend(old);
        self.disconnect_deadline = None;
        Ok(())
    }
    pub fn reconnect(&mut self, owner: &str) -> Result<()> {
        if self.owner.as_deref() != Some(owner) {
            bail!("session belongs to another device")
        }
        self.disconnect_deadline = None;
        Ok(())
    }
    pub fn disconnect(&mut self, owner: &str, now: Instant) {
        if self.owner.as_deref() == Some(owner) && self.disconnect_deadline.is_none() {
            self.disconnect_deadline = Some(now + self.grace);
        }
    }
    /// A new disconnect grace from now on; a disconnect already waiting ends by it too.
    pub fn set_grace(&mut self, grace: Duration, now: Instant) {
        self.grace = grace;
        if let Some(deadline) = &mut self.disconnect_deadline {
            *deadline = (*deadline).min(now + grace);
        }
    }
    pub fn should_close(&self, now: Instant) -> bool {
        self.disconnect_deadline
            .is_some_and(|deadline| now >= deadline)
    }
    pub fn close(&mut self) {
        self.game = None;
        self.owner = None;
        self.joined.clear();
        self.demoted.clear();
        self.disconnect_deadline = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shorter_grace_ends_a_waiting_disconnect_by_it() {
        let mut s = SessionState::new(Duration::from_secs(20));
        s.start("g".into(), "tv".into()).unwrap();
        let now = Instant::now();
        s.disconnect("tv", now);
        assert!(!s.should_close(now + Duration::from_secs(1)));
        s.set_grace(Duration::ZERO, now);
        assert!(s.should_close(now));
        s.reconnect("tv").unwrap();
        s.disconnect("tv", now);
        assert!(s.should_close(now), "the new grace for later disconnects");
    }

    #[test]
    fn hand_over_moves_the_owner_and_clears_the_grace() {
        let mut s = SessionState::new(Duration::from_secs(20));
        s.start("g".into(), "tv".into()).unwrap();
        let now = Instant::now();
        s.disconnect("tv", now);
        s.hand_over("phone").unwrap();
        assert_eq!(s.owner(), Some("phone"));
        assert!(!s.should_close(now + Duration::from_secs(60)));
        s.disconnect("tv", now); // the old owner's late EOF
        assert!(!s.should_close(now + Duration::from_secs(60)));
        assert!(s.reconnect("tv").is_err());
    }

    #[test]
    fn a_moved_lead_keeps_the_joined_screens_and_demotes_the_old_lead() {
        let mut s = SessionState::new(Duration::from_secs(20));
        assert!(s.move_lead("phone", Some(1)).is_err()); // no game
        s.start("g".into(), "tv".into()).unwrap();
        s.add_viewer("laptop", 3).unwrap();
        s.add_viewer("phone", 4).unwrap();
        s.move_lead("phone", Some(1)).unwrap();
        assert_eq!(s.owner(), Some("phone"));
        // The laptop keeps watching; the phone leads instead of watching.
        assert_eq!(s.viewers().collect::<Vec<_>>(), ["laptop"]);
        assert!(s.demoted(1));
        assert!(s.reconnect("tv").is_err());
    }

    #[test]
    fn viewers_are_recorded_beside_the_screen_and_end_with_it() {
        let mut s = SessionState::new(Duration::from_secs(20));
        assert!(s.add_viewer("phone", 2).is_err()); // no game
        s.start("g".into(), "tv".into()).unwrap();
        assert!(s.add_viewer("tv", 1).is_err()); // the screen itself
        s.add_viewer("phone", 2).unwrap();
        s.add_viewer("laptop", 3).unwrap();
        // The same device joining again replaces its entry and goes last.
        s.add_viewer("phone", 4).unwrap();
        assert_eq!(s.viewers().collect::<Vec<_>>(), ["laptop", "phone"]);
        assert_eq!(s.joined_connection("phone"), Some(4));
        s.remove_viewer(2); // the replaced connection's late EOF
        s.remove_viewer(3);
        assert_eq!(s.viewers().collect::<Vec<_>>(), ["phone"]);
        s.hand_over("laptop").unwrap();
        assert_eq!(s.viewers().count(), 0);
        s.add_viewer("phone", 2).unwrap();
        s.close();
        assert_eq!(s.viewers().count(), 0);
    }

    #[test]
    fn the_earliest_live_joined_screen_becomes_lead_and_the_last_one_starts_the_grace() {
        let mut s = SessionState::new(Duration::from_secs(20));
        s.start("g".into(), "tv".into()).unwrap();
        for (device, connection) in [("phone", 2), ("laptop", 3), ("tablet", 4)] {
            s.add_viewer(device, connection).unwrap();
        }
        let now = Instant::now();
        // The phone's lane already died: the laptop is next in join order.
        assert_eq!(s.promote(1, |c| c != 2), Some((3, "laptop".into())));
        assert_eq!(s.owner(), Some("laptop"));
        assert!(s.demoted(1));
        assert!(!s.demoted(3));
        assert_eq!(s.viewers().collect::<Vec<_>>(), ["tablet"]);
        // The old lead's late disconnect names a device that no longer leads.
        s.disconnect("tv", now);
        assert!(!s.should_close(now + Duration::from_secs(60)));
        assert_eq!(s.promote(3, |_| true), Some((4, "tablet".into())));
        assert_eq!(s.promote(4, |_| true), None);
        assert_eq!(s.owner(), Some("tablet"));
        s.disconnect("tablet", now);
        assert!(s.should_close(now + Duration::from_secs(20)));
        s.close();
        assert!(!s.demoted(1));
    }

    #[test]
    fn hand_over_needs_a_running_game_and_a_device() {
        let mut s = SessionState::new(Duration::from_secs(20));
        assert!(s.hand_over("phone").is_err());
        s.start("g".into(), "tv".into()).unwrap();
        assert!(s.hand_over("").is_err());
    }
}
