//! `group/leave-outbox-<entry>.json`: one `leave` this device signed, kept until one member
//! acknowledges it or 30 days pass.
//! The device is alone (with a new key) as soon as it leaves; the outbox remembers where the
//! members were so the entry still reaches them.
use super::{DeviceCard, Entry, GroupId, load_private, refuse_link, save_private};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

const PREFIX: &str = "leave-outbox-";
const VERSION: u32 = 1;
const MAX_FILE: u64 = 32 * 1024 * 1024;
/// The longest a leave waits for a member.
pub const KEEP_MS: u64 = 30 * 24 * 3600 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Target {
    pub card: DeviceCard,
    /// Where the member answered last ("ip:port").
    pub addresses: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Outbox {
    pub version: u32,
    pub group: GroupId,
    pub entry: Entry,
    /// The entry's past: a member that has not heard of all of it could not count the leave.
    #[serde(default)]
    pub past: Vec<Entry>,
    /// Unix milliseconds when the leave was first saved.
    pub saved_ms: u64,
    pub targets: Vec<Target>,
    /// The group's reach key, lowercase hex, so the LAN search still finds the members.
    #[serde(default)]
    pub reach_key: Option<String>,
}

impl Outbox {
    pub fn new(
        group: GroupId,
        entry: Entry,
        past: Vec<Entry>,
        saved_ms: u64,
        targets: Vec<Target>,
        reach_key: Option<[u8; 32]>,
    ) -> Outbox {
        Outbox {
            version: VERSION,
            group,
            entry,
            past,
            saved_ms,
            targets,
            reach_key: reach_key.map(|key| crate::cursor::hex(&key)),
        }
    }
    pub fn reach_key(&self) -> Option<[u8; 32]> {
        super::station::unhex32(self.reach_key.as_deref()?)
    }
    /// Every waiting leave with its file name, the newest first. A file that cannot be read is
    /// logged and passed over, so it does not hold back the others.
    pub fn load_all(directory: &Path) -> Result<Vec<(String, Outbox)>> {
        refuse_link(directory)?;
        let files = match std::fs::read_dir(directory) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            other => other?,
        };
        let mut waiting = Vec::new();
        for file in files {
            let Ok(name) = file?.file_name().into_string() else {
                continue;
            };
            if !(name.starts_with(PREFIX) && name.ends_with(".json")) {
                continue;
            }
            match load_private::<Outbox>(directory, &name, MAX_FILE, "leave outbox") {
                Ok(Some(outbox)) if outbox.version == VERSION => waiting.push((name, outbox)),
                Ok(Some(_)) => super::log::line("unsupported leave outbox version"),
                Ok(None) => {}
                Err(error) => super::log::line(&format!("leave outbox not read: {error:#}")),
            }
        }
        waiting.sort_by_key(|(_, outbox)| std::cmp::Reverse(outbox.saved_ms));
        Ok(waiting)
    }
    /// Keep it, and the name of its file.
    pub fn save(&self, directory: &Path) -> Result<String> {
        let file = format!("{PREFIX}{}.json", &self.entry.hash()[..16]);
        save_private(directory, &file, &serde_json::to_vec(self)?)?;
        Ok(file)
    }
    /// Drop the waiting leave in `file` (its name from `load_all`).
    pub fn clear(directory: &Path, file: &str) -> Result<()> {
        refuse_link(directory)?;
        match std::fs::remove_file(directory.join(file)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => Ok(other?),
        }
    }
}
