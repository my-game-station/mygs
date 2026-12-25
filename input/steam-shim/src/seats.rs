//! The seat file the host writes for a game: which virtual pad (by `phys`) is which player.
//! Its path is in `MYGS_STEAM_INPUT_SEATS`; JSON `{"version":1,"seats":[...]}` with
//! myinput's `EmulatorKind` names for `family`.

use crate::pads::PadFamily;
use myinput::EmulatorKind;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The environment variable that names the seat file.
pub const SEATS_ENV: &str = "MYGS_STEAM_INPUT_SEATS";

/// A seat file is a few hundred bytes; anything larger is not one.
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct SeatFile {
    pub seats: Vec<Seat>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Seat {
    pub slot: u8,
    pub phys: String,
    pub family: PadFamily,
}

#[derive(Deserialize)]
struct Wire {
    version: u32,
    seats: Vec<WireSeat>,
}

#[derive(Deserialize)]
struct WireSeat {
    slot: u8,
    phys: String,
    family: EmulatorKind,
}

impl SeatFile {
    /// The seat file's path from the environment, if set.
    pub fn env_path() -> Option<PathBuf> {
        std::env::var_os(SEATS_ENV)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }

    /// The marker beside the seat file that tells the host this game uses Steam Input:
    /// `<session>.uses-steam-input` (the host's `steam_input_seats::marker_path`).
    pub fn marker_path(seat_file: &Path) -> PathBuf {
        seat_file.with_extension("uses-steam-input")
    }

    /// None when the file is absent, unreadable, malformed or of another version: the
    /// caller then orders pads by creation.
    pub fn read(path: &Path) -> Option<SeatFile> {
        use std::{io::Read, os::unix::fs::OpenOptionsExt};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut text = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut text).ok()?;
        if text.len() as u64 > MAX_BYTES {
            return None;
        }
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Option<SeatFile> {
        let wire: Wire = serde_json::from_str(text).ok()?;
        let in_range = wire
            .seats
            .iter()
            .all(|s| usize::from(s.slot) < myinput::MAX_CONTROLLER_SLOTS);
        (wire.version == 1 && in_range).then(|| SeatFile {
            seats: wire
                .seats
                .into_iter()
                .map(|s| Seat {
                    slot: s.slot,
                    phys: s.phys,
                    family: s.family.into(),
                })
                .collect(),
        })
    }
}

#[cfg(test)]
#[path = "seats_tests.rs"]
pub(crate) mod tests;
