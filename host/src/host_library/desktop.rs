//! Desktop streaming: the 'Desktop' library entry, who may use it and the
//! portal's restore token.
//!
//! Off unless the owner turns `hosting.desktop_streaming` on at the host. Then every paired
//! device sees and starts the entry (paired devices are fully trusted). The
//! desktop counts as the one game per host. All checks run on the host.
//!
//! The session itself (portal capture, host audio, input to the real desktop) is not wired
//! into the session runtime yet: an admitted start answers `desktop-session-unavailable`.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// The entry's `/mygs/v1` id, shaped like every game id: SHA-256 of `mygs:desktop`.
pub const GAME_ID: &str = "f764e9b78a992ebd91763d688e0382683555e9c4c9a0cc59434e72462c0aea87";
/// `<profile>/desktop.json`, 0600: owned by this module.
pub const FILE: &str = "desktop.json";
const VERSION: u32 = 1;
/// One switch for the day the session runtime can run a desktop session.
const SESSION_BUILT: bool = false;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    version: u32,
    /// Lets the next capture start without the portal dialog. Used once: every start
    /// stores the token it got back. Never logged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_token: Option<String>,
}

fn decode(bytes: Option<&[u8]>) -> Result<State> {
    let Some(bytes) = bytes else {
        return Ok(State {
            version: VERSION,
            ..State::default()
        });
    };
    let state: State = serde_json::from_slice(bytes)?;
    ensure!(
        state.version == VERSION,
        "desktop.json has an unknown version"
    );
    Ok(state)
}

/// An unreadable or newer file is an error: callers then allow nobody.
pub fn load(profile: &Path) -> Result<State> {
    decode(crate::private_file::read_private_if_present(&profile.join(FILE))?.as_deref())
}

pub fn edit<T>(profile: &Path, change: impl FnOnce(&mut State) -> T) -> Result<T> {
    crate::private_file::edit_private_file(profile, FILE, |current| {
        let mut state = decode(current)?;
        let result = change(&mut state);
        Ok((Some(serde_json::to_vec_pretty(&state)?), result))
    })
}

/// Why a desktop start is refused. Codes are stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The setting is off, or this host's own app asked: there is no such entry.
    Off,
    Busy,
    Unavailable,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Off => "invalid-launch",
            Self::Busy => "host-busy",
            Self::Unavailable => "desktop-session-unavailable",
        }
    }
    pub fn status(self) -> u16 {
        match self {
            Self::Off => 404,
            Self::Busy => 409,
            Self::Unavailable => 501,
        }
    }
}

/// The start check, in this order: the switch, one game per host.
/// `local` is this host's own app, which sits at the desktop already.
pub fn admit(enabled: bool, local: bool, busy: bool) -> Result<(), Refusal> {
    if !enabled || local {
        return Err(Refusal::Off);
    }
    if busy {
        return Err(Refusal::Busy);
    }
    if !SESSION_BUILT {
        return Err(Refusal::Unavailable);
    }
    Ok(())
}

/// The library entry. `running` is whether the desktop session owns the host now.
pub fn entry(running: bool) -> Value {
    let mut entry = json!({
        "id": GAME_ID,
        "title_id": GAME_ID,
        "name": "Desktop",
        "source": "desktop",
        "source_id": "desktop",
        "installed": true,
        "launch_ready": SESSION_BUILT,
        "capabilities": [],
        "has_cheats": false,
        "local_running": false,
        "running": running,
    });
    if !SESSION_BUILT {
        entry["readiness_reason"] = json!("Not available yet");
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const TV: &str = "0b9e6a52-6f0e-4c58-9c36-3f1f0f6f2a11";

    #[test]
    fn a_start_is_refused_by_switch_then_a_busy_host() {
        let code = |enabled, local, busy| admit(enabled, local, busy).unwrap_err().code();
        // Off looks like a game that does not exist, whoever asks.
        assert_eq!(code(false, false, false), "invalid-launch");
        assert_eq!(code(false, false, true), "invalid-launch");
        assert_eq!(code(true, true, false), "invalid-launch");
        // One game per host: the desktop never starts beside a game.
        assert_eq!(code(true, false, true), "host-busy");
        assert_eq!(Refusal::Busy.status(), 409);
        // Until the session runtime runs a desktop session.
        assert_eq!(code(true, false, false), "desktop-session-unavailable");
    }

    #[test]
    fn the_state_file_is_private_versioned_and_keeps_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        assert_eq!(load(&profile).unwrap(), decode(None).unwrap());
        std::fs::create_dir(&profile).unwrap();
        edit(&profile, |state| state.restore_token = Some("t1".into())).unwrap();
        assert_eq!(load(&profile).unwrap().restore_token.as_deref(), Some("t1"));
        let path = profile.join(FILE);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
            json!({"version": 1, "restore_token": "t1"})
        );
    }

    #[test]
    fn a_newer_state_file_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        edit(&profile, |_| ()).unwrap();
        let path = profile.join(FILE);
        let newer = format!(r#"{{"version":2,"allowed":["{TV}"]}}"#);
        std::fs::write(&path, &newer).unwrap();
        assert!(load(&profile).is_err());
        assert!(edit(&profile, |state| state.restore_token = None).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    #[test]
    fn a_paired_device_has_no_route_to_the_switch_or_the_permission() {
        for (method, path) in [
            ("PUT", "/mygs/v1/host/preferences"),
            ("POST", "/mygs/v1/host/preferences"),
            ("POST", "/mygs/v1/settings"),
            ("PUT", "/mygs/v1/settings/hosting.desktop_streaming"),
            ("POST", "/mygs/v1/desktop/permission"),
            ("PUT", "/mygs/v1/my-devices/desktop"),
        ] {
            let request = mss_transport::feature::FeatureRequest {
                request_id: 1,
                method: method.into(),
                path: path.into(),
                body: Some(json!({"uuid": TV, "allowed": true})),
                if_none_match: None,
            };
            assert!(request.validate().is_err(), "{method} {path}");
        }
    }

    #[test]
    fn the_entry_is_not_startable_until_the_session_is_built() {
        let entry = entry(false);
        assert_eq!(entry["id"], GAME_ID);
        assert_eq!(entry["name"], "Desktop");
        assert_eq!(entry["launch_ready"], SESSION_BUILT);
        assert!(crate::launch_resolver::valid_game_id(GAME_ID));
        use sha2::{Digest, Sha256};
        let digest: String = Sha256::digest(b"mygs:desktop")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(GAME_ID, digest);
    }
}
